//! Guest-local Win64 `win32u.dll` palm-rejection delay-zone syscalls, matching
//! `user32.dll` private ordinal-only wrappers (`#2640`, `#2641`, `#2645`), and
//! the real `DelayZonePalmRejection` touch/pen/gesture consumer
//! (`win32u::palm294`).
//!
//! # Implemented exports
//! - `win32u!NtUserCreatePalmRejectionDelayZone(input_sink, rect, viewport_input_sink, viewport_rect, foreground_only) -> u32`:
//!   validates `rect` (16-byte `RECT`, unaligned allowed under SEH ->
//!   `ERROR_INVALID_PARAMETER = 87` on null/fault) and optional `viewport_rect`
//!   (read only when `viewport_input_sink != NULL`, else zeroed; fault -> `87`),
//!   resolves non-null `input_sink` and `viewport_input_sink` via
//!   `CompositionInputObject::ResolveHandle` (`sink68::resolve_sink_handle`,
//!   failing with `0` preserving `LastError`), records the owning thread TID,
//!   optional foreground process PID (`foreground_only != 0`), and allocates a
//!   non-zero monotonic `u32` delay-zone ID (`1..=u32::MAX`, wrapping to `1`).
//! - `win32u!NtUserDestroyPalmRejectionDelayZone(zone_id) -> BOOL`:
//!   removes `zone_id` iff it exists and is owned by the calling thread,
//!   releasing retained `CompositionInputSinkObject` references and returning
//!   `TRUE`/`FALSE` preserving `LastError`.
//! - `user32!#2640` (`CreatePalmRejectionDelayZone`, `-noname`):
//!   `(visual, rect, foreground_only, out_zone_id) -> HRESULT`. Pre-zeroes
//!   `*out_zone_id` if non-null, validates non-null arguments (`E_INVALIDARG`),
//!   QIs `visual` for `IID_IVisual` then `IID_IVisualInternal`, ensures an
//!   attached `CompositionInputSink` via `AddInputSinkToVisual` (slots `9`/`10`
//!   + `NtCreateCompositionInputSink` V1 `0xe8` fallback + `CloseHandle`),
//!   validating every COM method via `misc::combase::interface::method`,
//!   calls `NtUserCreatePalmRejectionDelayZone`, and maps `0 -> E_FAIL` /
//!   nonzero `-> S_OK`.
//! - `user32!#2641` (`CreatePalmRejectionDelayZoneWithViewportClipping`, `-noname`):
//!   `(visual, rect, viewport_visual, viewport_rect, foreground_only, out_zone_id) -> HRESULT`.
//!   Same COM acquisition and `AddInputSinkToVisual` protocol for both `visual`
//!   and `viewport_visual`, forwarding both sinks and rects to
//!   `NtUserCreatePalmRejectionDelayZone`.
//! - `user32!#2645` (`DestroyPalmRejectionDelayZone`, `-noname`):
//!   `(zone_id) -> HRESULT`. Calls `NtUserDestroyPalmRejectionDelayZone(zone_id)`
//!   and maps nonzero `-> S_OK`, zero `-> E_FAIL`.
//!
//! # Real guest touch/pen/gesture consumer (`DelayZonePalmRejection`)
//! - Implements the retail `win32kbase.sys` `DelayZonePalmRejection::ProcessInput`
//!   state machine (`Idle`/`Delaying`/`PassThrough`) over injected guest
//!   `PT_TOUCH` and `PT_PEN` frames via `user32::input::touch::injection`:
//!   - Tracks recent pen presence (`DisableTimeThreshold = 60_000 ms`).
//!   - Hit-tests `POINTER_FLAG_DOWN` touch contacts against active zones
//!     (`HitTestDelayZonePalmRejectionRegion`): optional foreground PID gate,
//!     4x4-to-3x2 `CompositionInputSink` screen-space transform
//!     (`Convert3dTo2dMatrix` + `TransformRect`) with `Weak<Window>` identity
//!     revalidation, optional `viewport_input_sink` `IntersectRect` gate,
//!     monitor-DPI `MulDiv(250, dpi, 96)` handedness expansion
//!     (`SM_MENUDROPALIGNMENT`), and `PtInRect`.
//!   - Delays matching touch frames (`WM_GESTURE` / `WM_TOUCH` / `WM_POINTER*`)
//!     for `DelayZonePalmRejectionThresholdMS = 175 ms`, waking blocked
//!     consumer message queues whenever a delay deadline becomes earlier.
//!   - If a pen enters while delaying, suppresses buffered palm contacts (and
//!     their subsequent updates/lift) so rejected palm gestures never fire.
//!   - If a touch contact lands outside all delay zones while delaying, cancels
//!     the delay and flushes buffered frames immediately.
//! - `flush_expired_delay_zones` / `next_delay_deadline_ms`: flushes buffered
//!   frames on `175 ms` expiry (`PalmRejectTimerProc`) during message polling
//!   and bounds blocking `GetMessageW` wait timeouts cleanly.
//! - `on_thread_exit(tid)` (`CleanUpDelayZonesOnThreadExit`) and
//!   `on_device_removed(device)` (`OnDeviceRemoval`).
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 11 `10.0.26100.863` `win32kbase.sys` +
//!   `win32kbase_6D76500C9E5AA59812CC93815DB95EA21.pdb`:
//!   - `NtUserCreatePalmRejectionDelayZone` (`0x1c01d2810..0x1c01d2932`, SEH
//!     scopes `0x1d2895..0x1d28ae -> 0x1d2900` and `0x1d28b3..0x1d28c4 -> 0x1d28c4`
//!     setting `ERROR_INVALID_PARAMETER = 0x57` on probe fault).
//!   - `NtUserDestroyPalmRejectionDelayZone` (`0x1c01d3620..0x1c01d36b0`).
//!   - `AddPalmRejectionDelayZone` (`0x1c0223574`),
//!     `DelayZonePalmRejection::AddDelayZoneToList` (`0x1c022278c`, `0x68`-byte
//!     `'Usdz'` `CPalmRejectZoneInfo`),
//!     `GetNewDelayZoneListIndex` (`0x1c017c1e0`, starts at `1`, skips `0`),
//!     `RemoveDelayZoneFromList` (`0x1c02231f8`, enforces creator thread match
//!     `gs:[0x188]`), `RemoveDelayZoneFromListInternal` (`0x1c018d27c`),
//!     `CleanUpDelayZonesOnThreadExit` (`0x1c0080ac0`),
//!     `Initialize` (`0x1c0170214`), `ReadSettingsFromRegKey` (`0x1c01709c0`:
//!     `RejectionEnabled = 1`, `DelayZonePalmRejectionThresholdMS = 0xaf (175)`,
//!     `DelayZonePalmRejectionExtensionSizeDips = 0xfa (250)`,
//!     `DisableTimeThreshold = 0xea60 (60000)`),
//!     `ProcessInput` (`0x1c00c60d4`), `HitTestRejectionRegion` (`0x1c0222f18`),
//!     `CPalmRejectZoneInfo::HitTestDelayZonePalmRejectionRegion` (`0x1c0222da0`),
//!     `GetInputRectFromInputSinkInScreenSpace` (`0x1c0222cec`),
//!     `Convert3dTo2dMatrix` (`0x1c0222ad8`), `TransformRect` (`0x1c022347c`),
//!     `PalmRejectTimerProc` (`0x1c0223108`),
//!     `DispatchBufferedInputFrames` (`0x1c0222b7c`),
//!     `SuppressDeadzoneContacts` (`0x1c022336c`).
//! - Windows 11 `10.0.22000.1455` (`ord 837/861`, SSN `0x13c8/0x13d9`),
//!   `10.0.22621.1078` (`ord 839/863`, SSN `0x13c9/0x13da`), and
//!   `10.0.26100.863` (`ord 849/874`, SSN `0x13ce/0x13e0`) `win32u.dll`.
//! - Windows 11 `10.0.26100.712` (`user32.dll` + PDB `20E5AE406791F46E08CB670A76AD4B7B`)
//!   and `10.0.28000.1516` (`user32.dll` + PDB `A5B0C75DF61B7F59C22DF9AE5F2D1C85`);
//!   absent/zero in `10.0.10240.18394` (zero ordinal reuse):
//!   - `#2640` `CreatePalmRejectionDelayZone` (`0x1800971c0` / `0x18009d0d0`, `-noname`),
//!   - `#2641` `CreatePalmRejectionDelayZoneWithViewportClipping` (`0x1800972a0` / `0x18009d1c0`, `-noname`),
//!   - `#2645` `DestroyPalmRejectionDelayZone` (`0x1800974f0` / `0x18009d420`, `-noname`),
//!   - `CreatePalmRejectionDelayZoneInternal` (`0x180096738`),
//!   - `AddInputSinkToVisual` (`0x180096624`, `IID_IVisual = 117e202d-a859-4c89-873b-c2aa566788e3`,
//!     `IID_IVisualInternal = 92179cc0-ae1f-48bc-a354-8f7a8800f2fb`, vtable `+0x48`/`+0x50`).
//!
//! # Lock ordering
//! `PALM_STATE` is strictly leaf-level: it is never held while calling into
//! `user32::window`, `user32::monitor`, `user32::input`, `user32::message`,
//! guest COM callbacks, queue wakeups, object drops, or buffered frame
//! dispatch closures.

use super::sink68::{
    resolve_sink_handle, CompositionInputSinkObject, NtCreateCompositionInputSink,
};
use crate::com::Guid;
use crate::handles;
use crate::kernel32::{memory, process, time};
use crate::misc::combase::interface as com_iface;
use crate::teb;
use crate::types::{
    err, BOOL, E_FAIL, E_INVALIDARG, E_POINTER, FALSE, HANDLE, HRESULT, S_OK,
};
use crate::user32::{input, message, misc, monitor, set_error, window, POINT, RECT};
use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const RECT_WIRE_SIZE: usize = 16;
const COMPOSITION_INPUT_SINK_V1_SIZE: usize = 0xe8;
const MAX_DELAY_ZONES: usize = 4096;
const MAX_BUFFERED_FRAMES: usize = 256;
const MAX_SUPPRESSED_CONTACTS: usize = 1024;
const MAX_WOKEN_TIDS: usize = 256;

/// Retail `DelayZonePalmRejectionThresholdMS` default (`0xaf` = 175 ms,
/// `win32kbase.sys` `0x1c0170a0b`).
const DELAY_THRESHOLD_MS: u64 = 175;
/// Retail `DelayZonePalmRejectionExtensionSizeDips` default (`0xfa` = 250 DIPs,
/// `win32kbase.sys` `0x1c0170a21`).
const EXTENSION_SIZE_DIPS: u32 = 250;
/// Retail `DisableTimeThreshold` default (`0xea60` = 60,000 ms,
/// `win32kbase.sys` `0x1c0170a37`).
const DISABLE_TIME_THRESHOLD_MS: u64 = 60_000;

const MONITOR_DEFAULTTONULL: u32 = 0;
const SM_MENUDROPALIGNMENT: i32 = 40;

const POINTER_FLAG_NEW: u32 = 0x0000_0001;
const POINTER_FLAG_INRANGE: u32 = 0x0000_0002;
const POINTER_FLAG_CANCELED: u32 = 0x0000_8000;
const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
const POINTER_FLAG_UP: u32 = 0x0004_0000;

const HANDEDNESS_MASK_BOTH: u32 = 0x3;

/// `Windows::UI::Composition::IVisual` (`user32.dll` `0x1800af8b8`).
const IID_IVISUAL: Guid = Guid {
    d1: 0x117e_202d,
    d2: 0xa859,
    d3: 0x4c89,
    d4: [0x87, 0x3b, 0xc2, 0xaa, 0x56, 0x67, 0x88, 0xe3],
};

/// `Windows::UI::Composition::Internal::IVisualInternal` (`user32.dll` `0x1800af8a8`).
const IID_IVISUAL_INTERNAL: Guid = Guid {
    d1: 0x9217_9cc0,
    d2: 0xae1f,
    d3: 0x48bc,
    d4: [0xa3, 0x54, 0x8f, 0x7a, 0x88, 0x00, 0xf2, 0xfb],
};

/// `IUnknown::QueryInterface` vtable slot (`+0x00 / 8 = 0`).
const SLOT_IUNKNOWN_QI: usize = 0;
/// `IUnknown::Release` vtable slot (`+0x10 / 8 = 2`).
const SLOT_IUNKNOWN_RELEASE: usize = 2;
/// `IVisualInternal::GetInputSink` vtable slot (`+0x48 / 8 = 9`).
const SLOT_IVISUAL_GET_INPUT_SINK: usize = 9;
/// `IVisualInternal::SetInputSink` vtable slot (`+0x50 / 8 = 10`).
const SLOT_IVISUAL_SET_INPUT_SINK: usize = 10;

const IDENTITY_4X4: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// Contact metadata passed by `user32::input::touch::injection` into the
/// delay-zone palm-rejection processor.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PalmContact {
    pub pointer_id: u32,
    pub flags: u32,
    pub pixel: POINT,
}

/// Pre-evaluated hit-test and timing data computed outside all locks before
/// entering the pointer-injection commit critical section.
pub(crate) struct FrameEval {
    any_contact_in_zone: bool,
    any_contact_outside_zone: bool,
    in_zone_down_ids: Vec<u32>,
    now_qpc: u64,
    now_inst: Instant,
}

/// Routing plan determined under the leaf `PALM_STATE` lock without mutating
/// state so `user32::input::touch::injection` can run `legacy::publish`
/// transactionally before committing `device.active` or `PALM_STATE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FramePlan {
    /// Dispatch immediately (caller runs `legacy::publish` before committing).
    DispatchNow,
    /// Hold in the bounded delay-zone buffer pending `175 ms` expiry, pen
    /// arrival, or an out-of-zone touch contact.
    Buffer,
    /// All contacts already belong to palm-suppressed pointers.
    Suppressed,
}

/// Deferred work collected while holding `PALM_STATE` and executed strictly
/// after both `PALM_STATE` and `DEVICES` locks have been released.
#[derive(Default)]
pub(crate) struct PendingPalmWork {
    to_dispatch: Vec<Box<dyn FnOnce() + Send>>,
    to_drop: Vec<BufferedTouchFrame>,
    dropped_queues: Vec<Arc<message::Queue>>,
    queues_to_wake: Vec<Arc<message::Queue>>,
}

impl PendingPalmWork {
    /// Returns `true` when deferred buffered frames must be dispatched in FIFO
    /// order before a subsequent synchronous frame.
    pub(crate) fn has_dispatch(&self) -> bool {
        !self.to_dispatch.is_empty()
    }

    /// Drops suppressed/retired frames and queues, wakes any live blocked
    /// consumer queues whose delay deadline became earlier, and executes
    /// flushed buffered frames in FIFO order. Must be called outside
    /// `PALM_STATE` and `DEVICES`.
    pub(crate) fn finish(self) {
        let Self {
            to_dispatch,
            to_drop,
            dropped_queues,
            queues_to_wake,
        } = self;
        drop(to_drop);
        drop(dropped_queues);
        for q in queues_to_wake {
            if message::queue_of(q.tid).is_some_and(|live| Arc::ptr_eq(&live, &q)) {
                q.call(|| {});
            }
        }
        for cb in to_dispatch {
            cb();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PalmRejectState {
    Idle,
    Delaying,
    PassThrough,
}

#[derive(Clone)]
struct DelayZoneEntry {
    id: u32,
    owner_tid: u32,
    rect: RECT,
    viewport_rect: RECT,
    foreground_pid: u32,
    input_sink: Option<Arc<CompositionInputSinkObject>>,
    viewport_input_sink: Option<Arc<CompositionInputSinkObject>>,
    extension_size_dips: u32,
    handedness_mask: u32,
}

struct BufferedTouchFrame {
    device: usize,
    contact_ids: Vec<u32>,
    in_zone_down_ids: Vec<u32>,
    ended_ids: Vec<u32>,
    target_entries: Vec<(usize, Arc<message::Queue>)>,
    dispatch: Box<dyn FnOnce() + Send>,
}

struct PalmRejectionManager {
    next_id: u32,
    zones: Vec<DelayZoneEntry>,
    pen_active_recently: bool,
    last_pen_qpc: u64,
    state: PalmRejectState,
    delay_deadline: Option<Instant>,
    woken_deadline: Option<Instant>,
    woken_tids: HashSet<u32>,
    locked_touch_device: usize,
    locked_pen_device: usize,
    active_touch_contacts: u32,
    active_pen_contacts: u32,
    buffered: VecDeque<BufferedTouchFrame>,
    suppressed_contacts: HashSet<(usize, u32)>,
}

impl Default for PalmRejectionManager {
    fn default() -> Self {
        Self {
            next_id: 1,
            zones: Vec::new(),
            pen_active_recently: false,
            last_pen_qpc: 0,
            state: PalmRejectState::Idle,
            delay_deadline: None,
            woken_deadline: None,
            woken_tids: HashSet::new(),
            locked_touch_device: 0,
            locked_pen_device: 0,
            active_touch_contacts: 0,
            active_pen_contacts: 0,
            buffered: VecDeque::new(),
            suppressed_contacts: HashSet::new(),
        }
    }
}

impl PalmRejectionManager {
    /// Matches `DelayZonePalmRejection::GetNewDelayZoneListIndex` (`0x1c017c1e0`):
    /// returns a non-zero unique `u32` ID (`1..=u32::MAX`, skipping `0` and any
    /// still-live zone ID on wrap).
    fn alloc_id(&mut self) -> u32 {
        loop {
            let id = self.next_id;
            let next = id.wrapping_add(1);
            self.next_id = if next == 0 { 1 } else { next };
            if id != 0 && self.zones.iter().all(|z| z.id != id) {
                return id;
            }
        }
    }

    fn finish_dispatch_transition(&mut self) {
        self.delay_deadline = None;
        self.woken_deadline = None;
        self.woken_tids.clear();
        if self.active_touch_contacts == 0 && self.active_pen_contacts == 0 {
            self.locked_touch_device = 0;
            self.locked_pen_device = 0;
            self.state = PalmRejectState::Idle;
        } else {
            self.state = PalmRejectState::PassThrough;
        }
    }

    fn drain_if_expired(&mut self, now_inst: Instant, pending: &mut PendingPalmWork) {
        if let Some(deadline) = self.delay_deadline {
            if now_inst >= deadline {
                for frame in self.buffered.drain(..) {
                    pending.to_dispatch.push(frame.dispatch);
                    pending
                        .dropped_queues
                        .extend(frame.target_entries.into_iter().map(|(_, q)| q));
                }
                self.finish_dispatch_transition();
            }
        }
    }

    fn collect_queue_wakes(
        &mut self,
        deadline: Instant,
        new_entries: &[(usize, Arc<message::Queue>)],
        caller_tid: u32,
        out: &mut Vec<Arc<message::Queue>>,
    ) {
        let earlier = self.woken_deadline.is_none_or(|prev| deadline < prev);
        if earlier {
            self.woken_deadline = Some(deadline);
            self.woken_tids.clear();
            for frame in &self.buffered {
                for (_, q) in &frame.target_entries {
                    if q.tid == caller_tid || self.woken_tids.len() >= MAX_WOKEN_TIDS {
                        continue;
                    }
                    if self.woken_tids.insert(q.tid) {
                        out.push(Arc::clone(q));
                    }
                }
            }
        }
        for (_, q) in new_entries {
            if q.tid == caller_tid || self.woken_tids.len() >= MAX_WOKEN_TIDS {
                continue;
            }
            if self.woken_tids.insert(q.tid) {
                out.push(Arc::clone(q));
            }
        }
    }
}

static PALM_STATE: LazyLock<Mutex<PalmRejectionManager>> =
    LazyLock::new(|| Mutex::new(PalmRejectionManager::default()));

fn qpc_now() -> u64 {
    let mut v = 0i64;
    unsafe {
        time::QueryPerformanceCounter(&mut v);
    }
    v.max(0) as u64
}

fn qpc_freq() -> u64 {
    let mut f = 0i64;
    unsafe {
        time::QueryPerformanceFrequency(&mut f);
    }
    f.max(1) as u64
}

fn qpc_elapsed_ms(start_qpc: u64, now_qpc: u64) -> u64 {
    let delta = now_qpc.saturating_sub(start_qpc);
    let freq = qpc_freq();
    ((delta as u128).saturating_mul(1000) / (freq as u128)) as u64
}

unsafe fn read_guest_rect(ptr: *const RECT) -> Option<RECT> {
    if ptr.is_null() {
        return None;
    }
    let mut buf = [0u8; RECT_WIRE_SIZE];
    memory::read_guest_io_bytes(ptr.cast::<u8>(), &mut buf).ok()?;
    Some(RECT {
        left: i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
        top: i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
        right: i32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
        bottom: i32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
    })
}

/// Matches `win32kbase!CPalmRejectZoneInfo::Convert3dTo2dMatrix` (`0x1c0222ad8`):
/// requires `m[3] == 0.0`, `m[7] == 0.0`, `m[11] == 0.0`, and `m[15] != 0.0`
/// (rejecting NaNs via IEEE 754 `ucomiss` parity checks).
fn convert_3d_to_2d_matrix(m: &[f32; 16]) -> Option<[f32; 6]> {
    if m[3] != 0.0 || m[7] != 0.0 || m[11] != 0.0 || m[15] == 0.0 || m[15].is_nan() {
        return None;
    }
    let w = m[15];
    Some([
        m[0] / w,
        m[1] / w,
        m[4] / w,
        m[5] / w,
        m[12] / w,
        m[13] / w,
    ])
}

/// Matches `win32kbase!CPalmRejectZoneInfo::TransformRect` (`0x1c022347c`):
/// affine 3x2 transform on `(left, top)` and `(right, bottom)` using `cvttss2si`
/// truncation toward zero.
fn transform_rect(r: RECT, mat: [f32; 6]) -> RECT {
    let [m11, m12, m21, m22, dx, dy] = mat;
    let l = r.left as f32;
    let t = r.top as f32;
    let ri = r.right as f32;
    let b = r.bottom as f32;
    RECT {
        left: (l * m11 + t * m21 + dx) as i32,
        top: (l * m12 + t * m22 + dy) as i32,
        right: (ri * m11 + b * m21 + dx) as i32,
        bottom: (ri * m12 + b * m22 + dy) as i32,
    }
}

/// Matches `win32kbase!CPalmRejectZoneInfo::GetInputRectFromInputSinkInScreenSpace`
/// (`0x1c0222cec`).
fn input_rect_in_screen_space(
    sink: Option<&CompositionInputSinkObject>,
    rect: RECT,
) -> RECT {
    let xform = sink
        .map(super::visual86::sink_screen_transform)
        .unwrap_or(IDENTITY_4X4);
    let mat2d = convert_3d_to_2d_matrix(&xform).unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    transform_rect(rect, mat2d)
}

fn rects_intersect(a: RECT, b: RECT) -> bool {
    let l = a.left.max(b.left);
    let t = a.top.max(b.top);
    let r = a.right.min(b.right);
    let bo = a.bottom.min(b.bottom);
    l < r && t < bo
}

fn pt_in_rect(r: RECT, pt: POINT) -> bool {
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

fn mul_div_round(num: i32, mul: i32, div: i32) -> i32 {
    if div == 0 {
        return -1;
    }
    let prod = i64::from(num) * i64::from(mul);
    let d = i64::from(div);
    let rounded = if (prod >= 0) == (d >= 0) {
        (prod + d / 2) / d
    } else {
        (prod - d / 2) / d
    };
    rounded.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Matches `win32kfull!GetUserHandedness` (`0x1c01eaff0`): returns `0` for
/// default LTR `SM_MENUDROPALIGNMENT == 0`, `1` when right-aligned (`!= 0`).
fn user_handedness() -> u32 {
    let align = unsafe { misc::GetSystemMetrics(SM_MENUDROPALIGNMENT) };
    u32::from(align != 0)
}

/// Matches `win32kbase!ApiSetIsProcessForeground` in the single-process guest
/// desktop: `true` iff a live foreground window belongs to `pid`.
fn is_process_foreground(pid: u32) -> bool {
    let fg = unsafe { input::GetForegroundWindow() };
    if fg.is_null() {
        return false;
    }
    let mut fg_pid = 0u32;
    let tid = unsafe { window::GetWindowThreadProcessId(fg, &mut fg_pid) };
    tid != 0 && fg_pid == pid
}

/// Matches `win32kbase!CPalmRejectZoneInfo::HitTestDelayZonePalmRejectionRegion`
/// (`0x1c0222da0`): transforms zone rect (and optional viewport rect), requires
/// non-empty `IntersectRect` when clipped, scales `extension_size_dips` by the
/// DPI of the monitor containing `(zone.left, zone.top)`, expands according to
/// `GetUserHandedness()`, and tests `PtInRect`.
fn hit_test_zone(zone: &DelayZoneEntry, pt: POINT) -> bool {
    let handedness = user_handedness();
    let hand_bit = 1u32 << handedness;
    if zone.handedness_mask & hand_bit == 0 {
        return false;
    }
    if zone.foreground_pid != 0 && !is_process_foreground(zone.foreground_pid) {
        return false;
    }
    let zone_screen = input_rect_in_screen_space(zone.input_sink.as_deref(), zone.rect);
    if let Some(ref vp_sink) = zone.viewport_input_sink {
        let vp_screen = input_rect_in_screen_space(Some(vp_sink.as_ref()), zone.viewport_rect);
        if !rects_intersect(zone_screen, vp_screen) {
            return false;
        }
    }
    let packed_origin =
        (zone_screen.left as u32 as u64) | ((zone_screen.top as u32 as u64) << 32);
    let hmon = unsafe { monitor::MonitorFromPoint(packed_origin, MONITOR_DEFAULTTONULL) };
    let ext_px = if hmon != 0 {
        let dpi = monitor::dpi_for_monitor(hmon).unwrap_or(96);
        mul_div_round(zone.extension_size_dips as i32, dpi as i32, 96)
    } else {
        0
    };
    let mut expanded = zone_screen;
    if handedness == 0 {
        expanded.left = expanded.left.saturating_sub(ext_px);
        expanded.top = expanded.top.saturating_sub(ext_px);
    } else {
        expanded.right = expanded.right.saturating_add(ext_px);
    }
    expanded.bottom = expanded.bottom.saturating_add(ext_px);
    pt_in_rect(expanded, pt)
}

fn hit_test_zones(zones: &[DelayZoneEntry], pt: POINT) -> bool {
    zones.iter().any(|z| hit_test_zone(z, pt))
}

/// Returns `true` if `(device, pointer_id)` is currently suppressed after a
/// delay-zone palm rejection triggered by pen arrival.
pub(crate) fn is_contact_suppressed(device: usize, pointer_id: u32) -> bool {
    let g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    g.suppressed_contacts.contains(&(device, pointer_id))
}

/// Returns `true` if any `(device, pid)` in `pointer_ids` is currently
/// palm-suppressed. Leaf lock safe under `DEVICES`.
pub(crate) fn any_contact_suppressed(device: usize, pointer_ids: &[u32]) -> bool {
    if pointer_ids.is_empty() {
        return false;
    }
    let g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    pointer_ids
        .iter()
        .any(|&pid| g.suppressed_contacts.contains(&(device, pid)))
}

/// Returns the remaining milliseconds until an armed delay-zone timer expires,
/// or `None` when not currently delaying. Rounds sub-millisecond remainders up
/// to `1 ms` to prevent spin-waiting, while returning `0` once expired.
pub(crate) fn next_delay_deadline_ms() -> Option<u32> {
    let g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let deadline = g.delay_deadline?;
    let rem = deadline.saturating_duration_since(Instant::now());
    let ms = if rem.is_zero() {
        0
    } else {
        ((rem.as_nanos() + 999_999) / 1_000_000).min(u32::MAX as u128 - 1) as u32
    };
    Some(ms)
}

/// Matches `win32kbase!DelayZonePalmRejection::PalmRejectTimerProc` (`0x1c0223108`)
/// -> `DispatchBufferedInputFrames` (`0x1c0222b7c`). Flushes buffered touch
/// frames whose `175 ms` delay has expired. Never holds `PALM_STATE` while
/// invoking frame dispatch closures.
pub(crate) fn flush_expired_delay_zones() -> bool {
    let pending = {
        let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(deadline) = g.delay_deadline else {
            return false;
        };
        if Instant::now() < deadline {
            return false;
        }
        let mut pending = PendingPalmWork::default();
        for frame in g.buffered.drain(..) {
            pending.to_dispatch.push(frame.dispatch);
            pending
                .dropped_queues
                .extend(frame.target_entries.into_iter().map(|(_, q)| q));
        }
        g.finish_dispatch_transition();
        pending
    };
    let flushed = !pending.to_dispatch.is_empty();
    pending.finish();
    flushed
}

/// Matches `win32kbase!DelayZonePalmRejection::CleanUpDelayZonesOnThreadExit`
/// (`0x1c0080ac0`): removes all delay zones created by `tid` and retires any
/// buffered target queue references owned by `tid`, releasing retained objects
/// strictly outside `PALM_STATE`.
pub(crate) fn on_thread_exit(tid: u32) {
    if tid == 0 {
        return;
    }
    let (removed, pending): (Vec<DelayZoneEntry>, PendingPalmWork) = {
        let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let mut pending = PendingPalmWork::default();
        g.woken_tids.remove(&tid);
        let mut out = Vec::new();
        let mut i = 0;
        while i < g.zones.len() {
            if g.zones[i].owner_tid == tid {
                out.push(g.zones.remove(i));
            } else {
                i += 1;
            }
        }
        let mut bi = 0;
        while bi < g.buffered.len() {
            let mut removed_any = false;
            let frame = &mut g.buffered[bi];
            let mut j = 0;
            while j < frame.target_entries.len() {
                if frame.target_entries[j].1.tid == tid {
                    let (_, q) = frame.target_entries.remove(j);
                    pending.dropped_queues.push(q);
                    removed_any = true;
                } else {
                    j += 1;
                }
            }
            if removed_any && frame.target_entries.is_empty() {
                if let Some(dead) = g.buffered.remove(bi) {
                    pending.to_drop.push(dead);
                }
            } else {
                bi += 1;
            }
        }
        if g.buffered.is_empty() && g.state == PalmRejectState::Delaying {
            g.finish_dispatch_transition();
        }
        (out, pending)
    };
    drop(removed);
    pending.finish();
}

/// Matches `win32kbase!DelayZonePalmRejection::OnDeviceRemoval` (`0x1c016c6b4`):
/// retires locked/suppressed/buffered state for a removed `device` under leaf
/// `PALM_STATE` without dispatching stale frames from a dead device. Caller
/// must run `PendingPalmWork::finish` after releasing `DEVICES`.
pub(crate) fn retire_device(device: usize) -> PendingPalmWork {
    let mut pending = PendingPalmWork::default();
    if device == 0 {
        return pending;
    }
    let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    g.suppressed_contacts.retain(|&(dev, _)| dev != device);
    let mut i = 0;
    while i < g.buffered.len() {
        if g.buffered[i].device == device {
            if let Some(frame) = g.buffered.remove(i) {
                pending.to_drop.push(frame);
            }
        } else {
            i += 1;
        }
    }
    if g.locked_touch_device == device {
        g.active_touch_contacts = 0;
        g.locked_touch_device = 0;
        if g.buffered.is_empty() && g.state == PalmRejectState::Delaying {
            g.finish_dispatch_transition();
        } else if g.active_pen_contacts == 0 && g.buffered.is_empty() {
            g.locked_pen_device = 0;
            g.state = PalmRejectState::Idle;
        }
    }
    if g.locked_pen_device == device {
        g.active_pen_contacts = 0;
        g.locked_pen_device = 0;
        if g.active_touch_contacts == 0 && g.buffered.is_empty() {
            g.locked_touch_device = 0;
            g.state = PalmRejectState::Idle;
        }
    }
    pending
}

/// Retires all in-flight contact tracking and buffered frames on a display
/// mode change under leaf `PALM_STATE` so pre-mode-change coordinates are
/// never dispatched. Caller must run `PendingPalmWork::finish` after releasing
/// `DEVICES`.
pub(crate) fn on_display_changed() -> PendingPalmWork {
    let mut pending = PendingPalmWork::default();
    let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    for frame in g.buffered.drain(..) {
        pending.to_drop.push(frame);
    }
    g.suppressed_contacts.clear();
    g.active_touch_contacts = 0;
    g.active_pen_contacts = 0;
    g.locked_touch_device = 0;
    g.locked_pen_device = 0;
    g.delay_deadline = None;
    g.woken_deadline = None;
    g.woken_tids.clear();
    g.state = PalmRejectState::Idle;
    pending
}

/// Retires active/suppressed/buffered palm-rejection state associated with a
/// destroyed target `hwnd` under leaf `PALM_STATE`. Caller must run
/// `PendingPalmWork::finish` after releasing `DEVICES`.
pub(crate) fn on_window_destroyed(
    hwnd: usize,
    dropped_contacts: &[(usize, bool, bool, Vec<u32>)],
) -> PendingPalmWork {
    let mut pending = PendingPalmWork::default();
    let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    for (device, is_pen, device_empty, ids) in dropped_contacts {
        if *device == 0 {
            continue;
        }
        for &pid in ids {
            g.suppressed_contacts.remove(&(*device, pid));
        }
        if *is_pen {
            if g.locked_pen_device == *device {
                if *device_empty {
                    g.active_pen_contacts = 0;
                } else {
                    g.active_pen_contacts = g.active_pen_contacts.saturating_sub(ids.len() as u32);
                }
            }
        } else if g.locked_touch_device == *device {
            if *device_empty {
                g.active_touch_contacts = 0;
            } else {
                g.active_touch_contacts = g.active_touch_contacts.saturating_sub(ids.len() as u32);
            }
        }
    }

    if hwnd != 0 {
        let mut i = 0;
        while i < g.buffered.len() {
            let mut removed_any = false;
            let frame = &mut g.buffered[i];
            let mut j = 0;
            while j < frame.target_entries.len() {
                if frame.target_entries[j].0 == hwnd {
                    let (_, q) = frame.target_entries.remove(j);
                    pending.dropped_queues.push(q);
                    removed_any = true;
                } else {
                    j += 1;
                }
            }
            if removed_any && frame.target_entries.is_empty() {
                if let Some(dead) = g.buffered.remove(i) {
                    pending.to_drop.push(dead);
                }
            } else {
                i += 1;
            }
        }
    }

    for (device, is_pen, _, ids) in dropped_contacts {
        if !*is_pen && !ids.is_empty() {
            for frame in &mut g.buffered {
                if frame.device == *device {
                    frame.contact_ids.retain(|id| !ids.contains(id));
                    frame.in_zone_down_ids.retain(|id| !ids.contains(id));
                    frame.ended_ids.retain(|id| !ids.contains(id));
                }
            }
        }
    }

    if g.buffered.is_empty() && g.state == PalmRejectState::Delaying {
        g.finish_dispatch_transition();
    } else if g.active_touch_contacts == 0
        && g.active_pen_contacts == 0
        && g.buffered.is_empty()
    {
        g.locked_touch_device = 0;
        g.locked_pen_device = 0;
        g.state = PalmRejectState::Idle;
    }
    pending
}

/// Pre-evaluates delay-zone hit-testing outside `PALM_STATE` and `DEVICES` so
/// window/monitor/foreground queries never run under either lock.
pub(crate) fn evaluate_frame(is_pen: bool, contacts: &[PalmContact]) -> FrameEval {
    let zones_snapshot: Vec<DelayZoneEntry> = if !is_pen
        && contacts.iter().any(|c| c.flags & POINTER_FLAG_DOWN != 0)
    {
        let g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if g.pen_active_recently && !g.zones.is_empty() {
            g.zones.clone()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let mut in_zone_down_ids = Vec::new();
    let mut any_contact_in_zone = false;
    let mut any_contact_outside_zone = false;
    if !is_pen {
        for c in contacts {
            if c.flags & POINTER_FLAG_DOWN != 0 {
                if !zones_snapshot.is_empty() && hit_test_zones(&zones_snapshot, c.pixel) {
                    any_contact_in_zone = true;
                    in_zone_down_ids.push(c.pointer_id);
                } else {
                    any_contact_outside_zone = true;
                }
            }
        }
    }

    FrameEval {
        any_contact_in_zone,
        any_contact_outside_zone,
        in_zone_down_ids,
        now_qpc: qpc_now(),
        now_inst: Instant::now(),
    }
}

/// Read-only routing decision under leaf `PALM_STATE` so `injection` can keep
/// `legacy::publish` strictly transactional before committing device or palm
/// state.
pub(crate) fn plan_pointer_frame(
    device: usize,
    is_pen: bool,
    contacts: &[PalmContact],
    eval: &FrameEval,
) -> FramePlan {
    if contacts.is_empty() {
        return FramePlan::Suppressed;
    }
    if is_pen {
        return FramePlan::DispatchNow;
    }
    let g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if g.locked_touch_device != 0 && g.locked_touch_device != device {
        return FramePlan::DispatchNow;
    }
    if contacts
        .iter()
        .all(|c| g.suppressed_contacts.contains(&(device, c.pointer_id)))
    {
        return FramePlan::Suppressed;
    }
    let any_canceled = contacts
        .iter()
        .any(|c| c.flags & POINTER_FLAG_CANCELED != 0);
    let pen_recent = g.pen_active_recently
        && qpc_elapsed_ms(g.last_pen_qpc, eval.now_qpc) <= DISABLE_TIME_THRESHOLD_MS;
    let effective_state = match g.state {
        PalmRejectState::Delaying if g.delay_deadline.is_some_and(|d| eval.now_inst >= d) => {
            if g.active_touch_contacts == 0 && g.active_pen_contacts == 0 {
                PalmRejectState::Idle
            } else {
                PalmRejectState::PassThrough
            }
        }
        other => other,
    };
    match effective_state {
        PalmRejectState::Idle => {
            if pen_recent
                && eval.any_contact_in_zone
                && !eval.any_contact_outside_zone
                && !any_canceled
                && g.buffered.len() < MAX_BUFFERED_FRAMES
            {
                FramePlan::Buffer
            } else {
                FramePlan::DispatchNow
            }
        }
        PalmRejectState::Delaying => {
            if eval.any_contact_outside_zone
                || any_canceled
                || g.buffered.len() >= MAX_BUFFERED_FRAMES
            {
                FramePlan::DispatchNow
            } else {
                FramePlan::Buffer
            }
        }
        PalmRejectState::PassThrough => FramePlan::DispatchNow,
    }
}

/// Commits a `FramePlan::DispatchNow` frame under leaf `PALM_STATE`, returning
/// any earlier buffered frames to dispatch (or suppressed frames to drop)
/// strictly after locks are released.
pub(crate) fn commit_dispatch_now(
    device: usize,
    is_pen: bool,
    contacts: &[PalmContact],
    eval: &FrameEval,
) -> PendingPalmWork {
    let mut pending = PendingPalmWork::default();
    let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    g.drain_if_expired(eval.now_inst, &mut pending);

    if is_pen {
        if g.locked_pen_device == 0 {
            g.locked_pen_device = device;
        }
        if g.locked_pen_device == device {
            g.last_pen_qpc = eval.now_qpc;
            g.pen_active_recently = true;
            let mut pen_entered = false;
            for c in contacts {
                if c.flags & POINTER_FLAG_NEW != 0 {
                    if g.active_pen_contacts == 0 {
                        pen_entered = true;
                    }
                    g.active_pen_contacts = g.active_pen_contacts.saturating_add(1);
                } else if c.flags & POINTER_FLAG_INRANGE == 0
                    || c.flags & POINTER_FLAG_CANCELED != 0
                {
                    g.active_pen_contacts = g.active_pen_contacts.saturating_sub(1);
                }
            }

            match g.state {
                PalmRejectState::Idle => {
                    if pen_entered {
                        g.state = PalmRejectState::PassThrough;
                    } else if g.active_pen_contacts == 0 && g.active_touch_contacts == 0 {
                        g.locked_pen_device = 0;
                        g.locked_touch_device = 0;
                    }
                }
                PalmRejectState::Delaying => {
                    if pen_entered {
                        // Suppress buffered palm-zone contacts before flushing
                        // any remaining non-suppressed frames.
                        g.delay_deadline = None;
                        g.woken_deadline = None;
                        g.woken_tids.clear();
                        let buffered: Vec<_> = g.buffered.drain(..).collect();
                        for frame in &buffered {
                            for &pid in &frame.in_zone_down_ids {
                                if g.suppressed_contacts.len() < MAX_SUPPRESSED_CONTACTS {
                                    g.suppressed_contacts.insert((frame.device, pid));
                                }
                            }
                        }
                        let mut ended_to_clear = Vec::new();
                        for frame in buffered {
                            let all_suppressed = !frame.contact_ids.is_empty()
                                && frame
                                    .contact_ids
                                    .iter()
                                    .all(|&pid| g.suppressed_contacts.contains(&(frame.device, pid)));
                            for &pid in &frame.ended_ids {
                                ended_to_clear.push((frame.device, pid));
                            }
                            if all_suppressed {
                                pending.to_drop.push(frame);
                            } else {
                                pending.to_dispatch.push(frame.dispatch);
                                pending
                                    .dropped_queues
                                    .extend(frame.target_entries.into_iter().map(|(_, q)| q));
                            }
                        }
                        for key in ended_to_clear {
                            g.suppressed_contacts.remove(&key);
                        }
                        g.finish_dispatch_transition();
                    }
                }
                PalmRejectState::PassThrough => {
                    if g.active_pen_contacts == 0 && g.active_touch_contacts == 0 {
                        g.locked_pen_device = 0;
                        g.locked_touch_device = 0;
                        g.state = PalmRejectState::Idle;
                    }
                }
            }
        }
        return pending;
    }

    if g.locked_touch_device == 0 {
        g.locked_touch_device = device;
    }
    if g.locked_touch_device == device {
        for c in contacts {
            if c.flags & POINTER_FLAG_DOWN != 0 {
                g.active_touch_contacts = g.active_touch_contacts.saturating_add(1);
            } else if c.flags & (POINTER_FLAG_UP | POINTER_FLAG_CANCELED) != 0 {
                g.active_touch_contacts = g.active_touch_contacts.saturating_sub(1);
                g.suppressed_contacts.remove(&(device, c.pointer_id));
            }
        }

        if g.pen_active_recently
            && qpc_elapsed_ms(g.last_pen_qpc, eval.now_qpc) > DISABLE_TIME_THRESHOLD_MS
        {
            g.pen_active_recently = false;
        }

        match g.state {
            PalmRejectState::Delaying => {
                for frame in g.buffered.drain(..) {
                    pending.to_dispatch.push(frame.dispatch);
                    pending
                        .dropped_queues
                        .extend(frame.target_entries.into_iter().map(|(_, q)| q));
                }
                g.finish_dispatch_transition();
            }
            PalmRejectState::Idle | PalmRejectState::PassThrough => {
                if g.active_pen_contacts == 0 && g.active_touch_contacts == 0 {
                    g.locked_pen_device = 0;
                    g.locked_touch_device = 0;
                    g.state = PalmRejectState::Idle;
                } else {
                    g.state = PalmRejectState::PassThrough;
                }
            }
        }
    }
    pending
}

/// Commits a `FramePlan::Buffer` touch frame under leaf `PALM_STATE`, arming
/// the `175 ms` delay deadline and collecting blocked consumer queues to wake
/// after locks are released.
pub(crate) fn commit_buffered(
    device: usize,
    contacts: &[PalmContact],
    eval: &FrameEval,
    target_entries: Vec<(usize, Arc<message::Queue>)>,
    dispatch: Box<dyn FnOnce() + Send>,
) -> PendingPalmWork {
    let caller_tid = teb::thread_id();
    let mut pending = PendingPalmWork::default();
    let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    g.drain_if_expired(eval.now_inst, &mut pending);

    if g.locked_touch_device == 0 {
        g.locked_touch_device = device;
    }
    if g.locked_touch_device != device {
        pending.to_dispatch.push(dispatch);
        pending
            .dropped_queues
            .extend(target_entries.into_iter().map(|(_, q)| q));
        return pending;
    }

    let mut any_canceled = false;
    let mut ended_ids = Vec::new();
    for c in contacts {
        if c.flags & POINTER_FLAG_DOWN != 0 {
            g.active_touch_contacts = g.active_touch_contacts.saturating_add(1);
        } else if c.flags & (POINTER_FLAG_UP | POINTER_FLAG_CANCELED) != 0 {
            g.active_touch_contacts = g.active_touch_contacts.saturating_sub(1);
            g.suppressed_contacts.remove(&(device, c.pointer_id));
            ended_ids.push(c.pointer_id);
        }
        if c.flags & POINTER_FLAG_CANCELED != 0 {
            any_canceled = true;
        }
    }

    if g.pen_active_recently
        && qpc_elapsed_ms(g.last_pen_qpc, eval.now_qpc) > DISABLE_TIME_THRESHOLD_MS
    {
        g.pen_active_recently = false;
    }

    match g.state {
        PalmRejectState::Idle => {
            if g.pen_active_recently
                && eval.any_contact_in_zone
                && !eval.any_contact_outside_zone
                && !any_canceled
                && g.buffered.len() < MAX_BUFFERED_FRAMES
            {
                let deadline = eval.now_inst + Duration::from_millis(DELAY_THRESHOLD_MS);
                g.delay_deadline = Some(deadline);
                g.state = PalmRejectState::Delaying;
                g.collect_queue_wakes(
                    deadline,
                    &target_entries,
                    caller_tid,
                    &mut pending.queues_to_wake,
                );
                g.buffered.push_back(BufferedTouchFrame {
                    device,
                    contact_ids: contacts.iter().map(|c| c.pointer_id).collect(),
                    in_zone_down_ids: eval.in_zone_down_ids.clone(),
                    ended_ids,
                    target_entries,
                    dispatch,
                });
            } else {
                if g.active_touch_contacts == 0 && g.active_pen_contacts == 0 {
                    g.locked_touch_device = 0;
                    g.locked_pen_device = 0;
                    g.state = PalmRejectState::Idle;
                } else {
                    g.state = PalmRejectState::PassThrough;
                }
                pending.to_dispatch.push(dispatch);
                pending
                    .dropped_queues
                    .extend(target_entries.into_iter().map(|(_, q)| q));
            }
        }
        PalmRejectState::Delaying => {
            if eval.any_contact_outside_zone
                || any_canceled
                || g.buffered.len() >= MAX_BUFFERED_FRAMES
            {
                for frame in g.buffered.drain(..) {
                    pending.to_dispatch.push(frame.dispatch);
                    pending
                        .dropped_queues
                        .extend(frame.target_entries.into_iter().map(|(_, q)| q));
                }
                g.finish_dispatch_transition();
                pending.to_dispatch.push(dispatch);
                pending
                    .dropped_queues
                    .extend(target_entries.into_iter().map(|(_, q)| q));
            } else {
                if let Some(deadline) = g.delay_deadline {
                    g.collect_queue_wakes(
                        deadline,
                        &target_entries,
                        caller_tid,
                        &mut pending.queues_to_wake,
                    );
                }
                g.buffered.push_back(BufferedTouchFrame {
                    device,
                    contact_ids: contacts.iter().map(|c| c.pointer_id).collect(),
                    in_zone_down_ids: eval.in_zone_down_ids.clone(),
                    ended_ids,
                    target_entries,
                    dispatch,
                });
            }
        }
        PalmRejectState::PassThrough => {
            if g.active_pen_contacts == 0 && g.active_touch_contacts == 0 {
                g.locked_pen_device = 0;
                g.locked_touch_device = 0;
                g.state = PalmRejectState::Idle;
            }
            pending.to_dispatch.push(dispatch);
            pending
                .dropped_queues
                .extend(target_entries.into_iter().map(|(_, q)| q));
        }
    }
    pending
}

/// Commits a `FramePlan::Suppressed` touch frame under leaf `PALM_STATE`,
/// retiring lifted/canceled suppressed contacts without delivering messages.
pub(crate) fn commit_suppressed(
    device: usize,
    contacts: &[PalmContact],
    eval: &FrameEval,
) -> PendingPalmWork {
    let mut pending = PendingPalmWork::default();
    let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    g.drain_if_expired(eval.now_inst, &mut pending);

    if g.locked_touch_device == device {
        for c in contacts {
            if c.flags & POINTER_FLAG_DOWN != 0 {
                g.active_touch_contacts = g.active_touch_contacts.saturating_add(1);
            } else if c.flags & (POINTER_FLAG_UP | POINTER_FLAG_CANCELED) != 0 {
                g.active_touch_contacts = g.active_touch_contacts.saturating_sub(1);
                g.suppressed_contacts.remove(&(device, c.pointer_id));
            }
        }
        if g.state == PalmRejectState::PassThrough
            && g.active_pen_contacts == 0
            && g.active_touch_contacts == 0
        {
            g.locked_pen_device = 0;
            g.locked_touch_device = 0;
            g.state = PalmRejectState::Idle;
        }
    }
    pending
}

/// Creates a palm-rejection delay zone on the calling thread (`win32kbase.sys`
/// `0x1c01d2810`, `AddPalmRejectionDelayZone` `0x1c0223574`,
/// `DelayZonePalmRejection::AddDelayZoneToList` `0x1c022278c`).
pub unsafe extern "win64" fn NtUserCreatePalmRejectionDelayZone(
    input_sink: HANDLE,
    rect: *const RECT,
    viewport_input_sink: HANDLE,
    viewport_rect: *const RECT,
    foreground_only: BOOL,
) -> u32 {
    let Some(zone_rect) = read_guest_rect(rect) else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let vp_rect = if !viewport_input_sink.is_null() {
        let Some(r) = read_guest_rect(viewport_rect) else {
            set_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        };
        r
    } else {
        RECT::default()
    };

    let resolved_sink = if !input_sink.is_null() {
        match resolve_sink_handle(input_sink) {
            Ok(obj) => Some(obj),
            Err(_) => return 0,
        }
    } else {
        None
    };

    let resolved_vp_sink = if !viewport_input_sink.is_null() {
        match resolve_sink_handle(viewport_input_sink) {
            Ok(obj) => Some(obj),
            Err(_) => return 0,
        }
    } else {
        None
    };

    let owner_tid = teb::thread_id();
    let foreground_pid = if foreground_only != FALSE {
        process::GetCurrentProcessId()
    } else {
        0
    };

    let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if g.zones.len() >= MAX_DELAY_ZONES {
        return 0;
    }
    let id = g.alloc_id();
    g.zones.insert(
        0,
        DelayZoneEntry {
            id,
            owner_tid,
            rect: zone_rect,
            viewport_rect: vp_rect,
            foreground_pid,
            input_sink: resolved_sink,
            viewport_input_sink: resolved_vp_sink,
            extension_size_dips: EXTENSION_SIZE_DIPS,
            handedness_mask: HANDEDNESS_MASK_BOTH,
        },
    );
    id
}

/// Destroys a palm-rejection delay zone owned by the calling thread
/// (`win32kbase.sys` `0x1c01d3620`,
/// `DelayZonePalmRejection::RemoveDelayZoneFromList` `0x1c02231f8`).
pub unsafe extern "win64" fn NtUserDestroyPalmRejectionDelayZone(zone_id: u32) -> BOOL {
    let tid = teb::thread_id();
    let removed = {
        let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = g.zones.iter().position(|z| z.id == zone_id) {
            if g.zones[pos].owner_tid != tid {
                return FALSE;
            }
            Some(g.zones.remove(pos))
        } else {
            None
        }
    };
    BOOL::from(removed.is_some())
}

/// Matches `user32.dll!AddInputSinkToVisual` (`0x180096624`):
/// queries `IVisualInternal::GetInputSink` (slot 9). If `*out_sink` is null,
/// creates a V1 (`0xe8`-byte) `CompositionInputSink`, attaches it via
/// `IVisualInternal::SetInputSink` (slot 10), closes the temporary handle, and
/// re-queries `GetInputSink`. Every COM method pointer is validated through
/// `misc::combase::interface::method` immediately before invocation.
unsafe fn add_input_sink_to_visual(visual_internal: *mut c_void) -> Result<HANDLE, HRESULT> {
    let get_fn = com_iface::method(visual_internal, SLOT_IVISUAL_GET_INPUT_SINK)?;
    let mut sink: HANDLE = null_mut();
    let mut hr = crate::call_guest8(
        get_fn,
        visual_internal as u64,
        (&mut sink as *mut HANDLE) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if !sink.is_null() {
        return Ok(sink);
    }

    let mut params = [0u8; COMPOSITION_INPUT_SINK_V1_SIZE];
    params[0..4].copy_from_slice(&(COMPOSITION_INPUT_SINK_V1_SIZE as u32).to_le_bytes());
    let mut created: HANDLE = null_mut();
    let st = NtCreateCompositionInputSink(params.as_ptr(), &mut created);
    let hr_nt = st | 0x1000_0000;
    if hr_nt < 0 {
        return Err(hr_nt);
    }

    let set_fn = match com_iface::method(visual_internal, SLOT_IVISUAL_SET_INPUT_SINK) {
        Ok(f) => f,
        Err(e) => {
            handles::close(created);
            return Err(e);
        }
    };
    hr = crate::call_guest8(
        set_fn,
        visual_internal as u64,
        created as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    handles::close(created);
    if hr < 0 {
        return Err(hr);
    }

    // Revalidate slot 9 after the guest SetInputSink callback returns.
    let get_fn2 = com_iface::method(visual_internal, SLOT_IVISUAL_GET_INPUT_SINK)?;
    sink = null_mut();
    hr = crate::call_guest8(
        get_fn2,
        visual_internal as u64,
        (&mut sink as *mut HANDLE) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    Ok(sink)
}

/// Matches `user32.dll!CreatePalmRejectionDelayZoneInternal` (`0x180096738`).
unsafe fn create_palm_rejection_delay_zone_internal(
    visual_internal: *mut c_void,
    rect: *const RECT,
    viewport_internal: *mut c_void,
    viewport_rect: *const RECT,
    foreground_only: BOOL,
    out_zone_id: *mut u32,
) -> HRESULT {
    if !out_zone_id.is_null()
        && memory::write_guest_io_bytes(out_zone_id.cast::<u8>(), &0u32.to_le_bytes()).is_err()
    {
        return E_POINTER;
    }
    if visual_internal.is_null() || rect.is_null() || out_zone_id.is_null() {
        return E_INVALIDARG;
    }

    let sink = match add_input_sink_to_visual(visual_internal) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    let vp_sink = if !viewport_internal.is_null() {
        match add_input_sink_to_visual(viewport_internal) {
            Ok(h) => h,
            Err(hr) => return hr,
        }
    } else {
        null_mut()
    };

    let id = NtUserCreatePalmRejectionDelayZone(
        sink,
        rect,
        vp_sink,
        viewport_rect,
        foreground_only,
    );
    if id == 0 {
        return E_FAIL;
    }
    if memory::write_guest_io_bytes(out_zone_id.cast::<u8>(), &id.to_le_bytes()).is_err() {
        let _ = NtUserDestroyPalmRejectionDelayZone(id);
        return E_POINTER;
    }
    S_OK
}

unsafe fn qi_interface(obj: *mut c_void, iid: &Guid) -> Result<*mut c_void, HRESULT> {
    let qi_fn = com_iface::method(obj, SLOT_IUNKNOWN_QI)?;
    let mut out: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi_fn,
        obj as u64,
        iid as *const Guid as u64,
        (&mut out as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() {
        return Err(E_POINTER);
    }
    // Verify the returned interface pointer exposes a valid Release slot.
    let _ = com_iface::method(out, SLOT_IUNKNOWN_RELEASE)?;
    Ok(out)
}

unsafe fn release_interface(obj: *mut c_void) {
    if !obj.is_null() {
        if let Ok(rel_fn) = com_iface::method(obj, SLOT_IUNKNOWN_RELEASE) {
            let _ = crate::call_guest8(rel_fn, obj as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

/// `user32.dll` ordinal `#2640` (`CreatePalmRejectionDelayZone`, `-noname`;
/// retail `10.0.26100.712` `0x1800971c0`, `10.0.28000.1516` `0x18009d0d0`).
pub(crate) unsafe extern "win64" fn create_palm_rejection_delay_zone(
    visual: *mut c_void,
    rect: *const RECT,
    foreground_only: BOOL,
    out_zone_id: *mut u32,
) -> HRESULT {
    if !out_zone_id.is_null()
        && memory::write_guest_io_bytes(out_zone_id.cast::<u8>(), &0u32.to_le_bytes()).is_err()
    {
        return E_POINTER;
    }
    if visual.is_null() || out_zone_id.is_null() || rect.is_null() {
        return E_INVALIDARG;
    }

    let iv = match qi_interface(visual, &IID_IVISUAL) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let ivi = match qi_interface(iv, &IID_IVISUAL_INTERNAL) {
        Ok(p) => p,
        Err(hr) => {
            release_interface(iv);
            return hr;
        }
    };
    let hr = create_palm_rejection_delay_zone_internal(
        ivi,
        rect,
        null_mut(),
        std::ptr::null(),
        foreground_only,
        out_zone_id,
    );
    release_interface(ivi);
    release_interface(iv);
    hr
}

/// `user32.dll` ordinal `#2641`
/// (`CreatePalmRejectionDelayZoneWithViewportClipping`, `-noname`;
/// retail `10.0.26100.712` `0x1800972a0`, `10.0.28000.1516` `0x18009d1c0`).
pub(crate) unsafe extern "win64" fn create_palm_rejection_delay_zone_with_viewport_clipping(
    visual: *mut c_void,
    rect: *const RECT,
    viewport_visual: *mut c_void,
    viewport_rect: *const RECT,
    foreground_only: BOOL,
    out_zone_id: *mut u32,
) -> HRESULT {
    if !out_zone_id.is_null()
        && memory::write_guest_io_bytes(out_zone_id.cast::<u8>(), &0u32.to_le_bytes()).is_err()
    {
        return E_POINTER;
    }
    if visual.is_null()
        || rect.is_null()
        || viewport_visual.is_null()
        || viewport_rect.is_null()
        || out_zone_id.is_null()
    {
        return E_INVALIDARG;
    }

    let iv = match qi_interface(visual, &IID_IVISUAL) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let vp_iv = match qi_interface(viewport_visual, &IID_IVISUAL) {
        Ok(p) => p,
        Err(hr) => {
            release_interface(iv);
            return hr;
        }
    };
    let ivi = match qi_interface(iv, &IID_IVISUAL_INTERNAL) {
        Ok(p) => p,
        Err(hr) => {
            release_interface(vp_iv);
            release_interface(iv);
            return hr;
        }
    };
    let vp_ivi = match qi_interface(vp_iv, &IID_IVISUAL_INTERNAL) {
        Ok(p) => p,
        Err(hr) => {
            release_interface(ivi);
            release_interface(vp_iv);
            release_interface(iv);
            return hr;
        }
    };

    let hr = create_palm_rejection_delay_zone_internal(
        ivi,
        rect,
        vp_ivi,
        viewport_rect,
        foreground_only,
        out_zone_id,
    );
    release_interface(vp_ivi);
    release_interface(ivi);
    release_interface(vp_iv);
    release_interface(iv);
    hr
}

/// `user32.dll` ordinal `#2645` (`DestroyPalmRejectionDelayZone`, `-noname`;
/// retail `10.0.26100.712` `0x1800974f0`, `10.0.28000.1516` `0x18009d420`).
pub(crate) unsafe extern "win64" fn destroy_palm_rejection_delay_zone(zone_id: u32) -> HRESULT {
    if NtUserDestroyPalmRejectionDelayZone(zone_id) != FALSE {
        S_OK
    } else {
        E_FAIL
    }
}

#[cfg(test)]
pub(crate) fn reset_for_test() {
    let old = {
        let mut g = PALM_STATE.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    };
    drop(old);
}

#[cfg(test)]
pub(crate) fn buffered_count_for_test() -> usize {
    PALM_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .buffered
        .len()
}

#[cfg(test)]
pub(crate) fn suppressed_count_for_test() -> usize {
    PALM_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .suppressed_contacts
        .len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::register_vtable_once;
    use crate::misc::win32u::sink68::{
        NtCloseCompositionInputSink, NtDuplicateCompositionInputSink,
    };
    use crate::ntdll::STATUS_SUCCESS;
    use crate::types::{E_NOINTERFACE, E_NOTIMPL, HWND, LPCWSTR, TRUE};
    use crate::user32::{
        class, cursor, message, ws, MSG, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ptr::null;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, OnceLock};

    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
    const WM_GESTURE: u32 = 0x0119;
    const PT_TOUCH: u32 = 2;
    const PT_PEN: u32 = 3;
    const FEEDBACK_NONE: u32 = 3;
    const PTI_SIZE: usize = 152;
    const PF_INRANGE: u32 = 0x0000_0002;
    const PF_INCONTACT: u32 = 0x0000_0004;
    const PF_DOWN: u32 = 0x0001_0000;
    const PF_UP: u32 = 0x0004_0000;

    fn reset_state() {
        reset_for_test();
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(class_name: &str, x: i32, y: i32, w: i32, h: i32) -> (HWND, Vec<u16>) {
        let cls = wide_z(class_name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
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
            ws::POPUP | ws::VISIBLE,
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

    unsafe fn create_window_sink(hwnd: HWND) -> HANDLE {
        let mut params = [0u8; COMPOSITION_INPUT_SINK_V1_SIZE];
        params[0..4].copy_from_slice(&(COMPOSITION_INPUT_SINK_V1_SIZE as u32).to_le_bytes());
        // Queue 0 at +0x08: CIQ_WINDOW (2), hwnd at +0x10.
        params[0x08..0x0c].copy_from_slice(&2u32.to_le_bytes());
        params[0x10..0x18].copy_from_slice(&(hwnd as usize as u64).to_le_bytes());
        let mut h: HANDLE = null_mut();
        assert_eq!(
            NtCreateCompositionInputSink(params.as_ptr(), &mut h),
            STATUS_SUCCESS
        );
        assert!(!h.is_null());
        h
    }

    fn build_touch_pti(id: u32, x: i32, y: i32, flags: u32) -> [u8; PTI_SIZE] {
        let mut out = [0u8; PTI_SIZE];
        out[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        out[8..12].copy_from_slice(&PT_TOUCH.to_le_bytes());
        out[12..16].copy_from_slice(&id.to_le_bytes());
        out[20..24].copy_from_slice(&flags.to_le_bytes());
        out[40..44].copy_from_slice(&x.to_le_bytes());
        out[44..48].copy_from_slice(&y.to_le_bytes());
        out[108..112].copy_from_slice(&7u32.to_le_bytes());
        out[112..116].copy_from_slice(&(x - 2).to_le_bytes());
        out[116..120].copy_from_slice(&(y - 2).to_le_bytes());
        out[120..124].copy_from_slice(&(x + 2).to_le_bytes());
        out[124..128].copy_from_slice(&(y + 2).to_le_bytes());
        out[144..148].copy_from_slice(&90u32.to_le_bytes());
        out[148..152].copy_from_slice(&512u32.to_le_bytes());
        out
    }

    fn build_pen_pti(id: u32, x: i32, y: i32, flags: u32, pressure: u32) -> [u8; PTI_SIZE] {
        let mut out = [0u8; PTI_SIZE];
        out[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
        out[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
        out[12..16].copy_from_slice(&id.to_le_bytes());
        out[20..24].copy_from_slice(&flags.to_le_bytes());
        out[40..44].copy_from_slice(&x.to_le_bytes());
        out[44..48].copy_from_slice(&y.to_le_bytes());
        out[108..112].copy_from_slice(&1u32.to_le_bytes());
        out[112..116].copy_from_slice(&pressure.to_le_bytes());
        out
    }

    #[repr(C)]
    struct MockVisual {
        vtbl: *const usize,
        refs: i32,
        accept_visual: bool,
        accept_internal: bool,
        fail_set_sink: HRESULT,
        corrupt_get_after_set: *mut usize,
        sink: HANDLE,
        get_calls: u32,
        set_calls: u32,
    }

    unsafe extern "win64" fn mock_qi(
        this: *mut MockVisual,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let m = &mut *this;
        let g = riid.read_unaligned();
        if (g == IID_IVISUAL && m.accept_visual)
            || (g == IID_IVISUAL_INTERNAL && m.accept_internal)
        {
            m.refs += 1;
            out.write_unaligned(this.cast());
            return S_OK;
        }
        out.write_unaligned(null_mut());
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_addref(this: *mut MockVisual) -> u32 {
        let m = &mut *this;
        m.refs += 1;
        m.refs as u32
    }

    unsafe extern "win64" fn mock_release(this: *mut MockVisual) -> u32 {
        let m = &mut *this;
        m.refs -= 1;
        m.refs.max(0) as u32
    }

    unsafe extern "win64" fn mock_get_sink(
        this: *mut MockVisual,
        out_sink: *mut HANDLE,
    ) -> HRESULT {
        let m = &mut *this;
        m.get_calls += 1;
        out_sink.write_unaligned(m.sink);
        S_OK
    }

    unsafe extern "win64" fn mock_set_sink(this: *mut MockVisual, sink: HANDLE) -> HRESULT {
        let m = &mut *this;
        m.set_calls += 1;
        if m.fail_set_sink < 0 {
            return m.fail_set_sink;
        }
        if !m.sink.is_null() {
            let _ = NtCloseCompositionInputSink(m.sink);
            m.sink = null_mut();
        }
        if !sink.is_null() {
            let mut dup: HANDLE = null_mut();
            let st = NtDuplicateCompositionInputSink(sink, &mut dup);
            if st < 0 {
                return st | 0x1000_0000;
            }
            m.sink = dup;
        }
        if !m.corrupt_get_after_set.is_null() {
            // Corrupt vtable slot 9 (GetInputSink) to a non-executable address
            // so the second GetInputSink revalidation must reject it.
            *m.corrupt_get_after_set = (this as usize) | 1;
        }
        S_OK
    }

    fn mock_vtbl_slots() -> [usize; 11] {
        [
            mock_qi as *const () as usize,
            mock_addref as *const () as usize,
            mock_release as *const () as usize,
            0,
            0,
            0,
            0,
            0,
            0,
            mock_get_sink as *const () as usize,
            mock_set_sink as *const () as usize,
        ]
    }

    fn registered_mock_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
        register_vtable_once(&VTBL, mock_vtbl_slots)
    }

    fn new_mock_visual(sink: HANDLE) -> MockVisual {
        MockVisual {
            vtbl: registered_mock_vtbl(),
            refs: 1,
            accept_visual: true,
            accept_internal: true,
            fail_set_sink: S_OK,
            corrupt_get_after_set: null_mut(),
            sink,
            get_calls: 0,
            set_calls: 0,
        }
    }

    fn run_frame(
        device: usize,
        is_pen: bool,
        contacts: &[PalmContact],
        dispatch: Box<dyn FnOnce() + Send>,
    ) -> FramePlan {
        flush_expired_delay_zones();
        let eval = evaluate_frame(is_pen, contacts);
        let plan = plan_pointer_frame(device, is_pen, contacts, &eval);
        match plan {
            FramePlan::DispatchNow => {
                let pending = commit_dispatch_now(device, is_pen, contacts, &eval);
                pending.finish();
                dispatch();
            }
            FramePlan::Buffer => {
                let pending = commit_buffered(device, contacts, &eval, Vec::new(), dispatch);
                pending.finish();
            }
            FramePlan::Suppressed => {
                let pending = commit_suppressed(device, contacts, &eval);
                drop(dispatch);
                pending.finish();
            }
        }
        plan
    }

    #[test]
    fn syscall_validation_ownership_and_thread_exit_cleanup() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();

        unsafe {
            // Null rect -> ERROR_INVALID_PARAMETER (87), returns 0.
            teb::set_last_error(0x1111);
            assert_eq!(
                NtUserCreatePalmRejectionDelayZone(null_mut(), null(), null_mut(), null(), FALSE),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Valid rect with non-null viewport sink + null viewport_rect -> 87.
            let r = RECT::new(10, 10, 80, 80);
            let mut params = [0u8; COMPOSITION_INPUT_SINK_V1_SIZE];
            params[0..4].copy_from_slice(&(COMPOSITION_INPUT_SINK_V1_SIZE as u32).to_le_bytes());
            let mut sink: HANDLE = null_mut();
            assert_eq!(
                NtCreateCompositionInputSink(params.as_ptr(), &mut sink),
                STATUS_SUCCESS
            );

            teb::set_last_error(0x2222);
            assert_eq!(
                NtUserCreatePalmRejectionDelayZone(sink, &r, sink, null(), FALSE),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid sink handle -> returns 0 preserving LastError.
            teb::set_last_error(0x3333);
            assert_eq!(
                NtUserCreatePalmRejectionDelayZone(
                    0xdead_beefusize as HANDLE,
                    &r,
                    null_mut(),
                    null(),
                    FALSE
                ),
                0
            );
            assert_eq!(teb::last_error(), 0x3333);

            // Unaligned rect succeeds and preserves LastError; IDs start at 1.
            let mut raw = [0u8; 20];
            raw[1..5].copy_from_slice(&20i32.to_le_bytes());
            raw[5..9].copy_from_slice(&30i32.to_le_bytes());
            raw[9..13].copy_from_slice(&90i32.to_le_bytes());
            raw[13..17].copy_from_slice(&100i32.to_le_bytes());
            teb::set_last_error(0x4444);
            let id1 = NtUserCreatePalmRejectionDelayZone(
                sink,
                raw.as_ptr().add(1).cast::<RECT>(),
                null_mut(),
                0xdeadusize as *const RECT, // ignored when viewport_input_sink == NULL
                FALSE,
            );
            assert_eq!(id1, 1);
            assert_eq!(teb::last_error(), 0x4444);

            // Closing the caller's sink handle keeps the zone's retained reference alive.
            assert_eq!(NtCloseCompositionInputSink(sink), STATUS_SUCCESS);

            // Another thread cannot destroy id1, and its own zone cleans up on thread exit.
            let worker_id = std::thread::spawn(move || {
                assert_eq!(NtUserDestroyPalmRejectionDelayZone(id1), FALSE);
                let wr = RECT::new(0, 0, 50, 50);
                let wid = NtUserCreatePalmRejectionDelayZone(
                    null_mut(),
                    &wr,
                    null_mut(),
                    null(),
                    FALSE,
                );
                assert_ne!(wid, 0);
                on_thread_exit(teb::thread_id());
                assert_eq!(NtUserDestroyPalmRejectionDelayZone(wid), FALSE);
                wid
            })
            .join()
            .unwrap();
            assert_ne!(worker_id, id1);

            // Creator destroys id1 once -> TRUE; second destroy -> FALSE preserving LastError.
            teb::set_last_error(0x5555);
            assert_eq!(NtUserDestroyPalmRejectionDelayZone(id1), TRUE);
            assert_eq!(teb::last_error(), 0x5555);
            assert_eq!(NtUserDestroyPalmRejectionDelayZone(id1), FALSE);
            assert_eq!(teb::last_error(), 0x5555);
        }
    }

    #[test]
    fn user32_wrappers_com_validation_revalidation_and_viewport_clipping() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();

        unsafe {
            let r = RECT::new(40, 40, 120, 120);
            let vp_disjoint = RECT::new(400, 400, 500, 500);
            let vp_overlap = RECT::new(80, 80, 200, 200);

            // Pre-zeroes out_zone_id (including unaligned) even on E_INVALIDARG.
            let mut unaligned_out = [0xAAu8; 8];
            let out_ptr = unaligned_out.as_mut_ptr().add(1).cast::<u32>();
            out_ptr.write_unaligned(0xCAFE_BABEu32);
            assert_eq!(
                create_palm_rejection_delay_zone(null_mut(), &r, FALSE, out_ptr),
                E_INVALIDARG
            );
            assert_eq!(out_ptr.read_unaligned(), 0);
            assert_eq!((unaligned_out[0], unaligned_out[5]), (0xAA, 0xAA));

            // Invalid COM object pointer -> E_POINTER.
            let mut zone_id = 0x1234u32;
            assert_eq!(
                create_palm_rejection_delay_zone(
                    0xdeadusize as *mut c_void,
                    &r,
                    FALSE,
                    &mut zone_id
                ),
                E_POINTER
            );
            assert_eq!(zone_id, 0);

            // Non-executable vtable slot (pointing to stack data) -> E_POINTER.
            let stack_dummy = 0x9090_9090u64;
            let mut bad_exec_vtbl = mock_vtbl_slots();
            bad_exec_vtbl[SLOT_IVISUAL_GET_INPUT_SINK] = (&stack_dummy as *const u64) as usize;
            let mut bad_exec_vis = new_mock_visual(null_mut());
            bad_exec_vis.vtbl = bad_exec_vtbl.as_ptr();
            assert_eq!(
                create_palm_rejection_delay_zone(
                    (&mut bad_exec_vis as *mut MockVisual).cast(),
                    &r,
                    FALSE,
                    &mut zone_id,
                ),
                E_POINTER
            );
            assert_eq!(bad_exec_vis.refs, 1);

            // Null GetInputSink slot -> E_NOTIMPL.
            let mut null_slot_vtbl = mock_vtbl_slots();
            null_slot_vtbl[SLOT_IVISUAL_GET_INPUT_SINK] = 0;
            let mut null_slot_vis = new_mock_visual(null_mut());
            null_slot_vis.vtbl = null_slot_vtbl.as_ptr();
            assert_eq!(
                create_palm_rejection_delay_zone(
                    (&mut null_slot_vis as *mut MockVisual).cast(),
                    &r,
                    FALSE,
                    &mut zone_id,
                ),
                E_NOTIMPL
            );
            assert_eq!(null_slot_vis.refs, 1);

            // Callback revalidation: SetInputSink corrupts vtable slot 9 before
            // returning S_OK -> second GetInputSink revalidation rejects with E_POINTER.
            let mut mut_vtbl = mock_vtbl_slots();
            let mut reval_vis = new_mock_visual(null_mut());
            reval_vis.vtbl = mut_vtbl.as_ptr();
            reval_vis.corrupt_get_after_set = &mut mut_vtbl[SLOT_IVISUAL_GET_INPUT_SINK];
            assert_eq!(
                create_palm_rejection_delay_zone(
                    (&mut reval_vis as *mut MockVisual).cast(),
                    &r,
                    FALSE,
                    &mut zone_id,
                ),
                E_POINTER
            );
            assert_eq!(reval_vis.refs, 1);
            assert_eq!(reval_vis.get_calls, 1);
            assert_eq!(reval_vis.set_calls, 1);
            assert!(!reval_vis.sink.is_null());
            assert_eq!(NtCloseCompositionInputSink(reval_vis.sink), STATUS_SUCCESS);

            // QI failure for IVisual -> E_NOINTERFACE, refcount unchanged.
            let mut bad_vis = new_mock_visual(null_mut());
            bad_vis.accept_visual = false;
            zone_id = 99;
            assert_eq!(
                create_palm_rejection_delay_zone(
                    (&mut bad_vis as *mut MockVisual).cast(),
                    &r,
                    FALSE,
                    &mut zone_id,
                ),
                E_NOINTERFACE
            );
            assert_eq!(zone_id, 0);
            assert_eq!(bad_vis.refs, 1);

            // SetInputSink failure propagates HRESULT and releases COM refs.
            let mut fail_vis = new_mock_visual(null_mut());
            fail_vis.fail_set_sink = E_ACCESSDENIED;
            assert_eq!(
                create_palm_rejection_delay_zone(
                    (&mut fail_vis as *mut MockVisual).cast(),
                    &r,
                    FALSE,
                    &mut zone_id,
                ),
                E_ACCESSDENIED
            );
            assert_eq!(fail_vis.refs, 1);
            assert_eq!(fail_vis.set_calls, 1);

            // Null initial sink + unaligned out_zone_id -> creates V1 sink, sets & re-gets.
            let mut vis = new_mock_visual(null_mut());
            let mut vp_vis = new_mock_visual(null_mut());
            assert_eq!(
                create_palm_rejection_delay_zone_with_viewport_clipping(
                    (&mut vis as *mut MockVisual).cast(),
                    &r,
                    (&mut vp_vis as *mut MockVisual).cast(),
                    &vp_disjoint,
                    FALSE,
                    out_ptr,
                ),
                S_OK
            );
            zone_id = out_ptr.read_unaligned();
            assert_ne!(zone_id, 0);
            assert_eq!((unaligned_out[0], unaligned_out[5]), (0xAA, 0xAA));
            assert_eq!(vis.refs, 1);
            assert_eq!(vp_vis.refs, 1);
            assert_eq!(vis.get_calls, 2);
            assert_eq!(vis.set_calls, 1);
            assert!(!vis.sink.is_null());

            // Disjoint viewport clips zone out -> miss.
            {
                let zones = PALM_STATE.lock().unwrap().zones.clone();
                assert!(!hit_test_zones(&zones, POINT { x: 60, y: 60 }));
            }
            assert_eq!(destroy_palm_rejection_delay_zone(zone_id), S_OK);
            assert_eq!(destroy_palm_rejection_delay_zone(zone_id), E_FAIL);

            // Overlapping viewport -> hit (and reuses existing sinks without SetInputSink).
            let prev_set = vis.set_calls;
            assert_eq!(
                create_palm_rejection_delay_zone_with_viewport_clipping(
                    (&mut vis as *mut MockVisual).cast(),
                    &r,
                    (&mut vp_vis as *mut MockVisual).cast(),
                    &vp_overlap,
                    FALSE,
                    &mut zone_id,
                ),
                S_OK
            );
            assert_eq!(vis.set_calls, prev_set);
            {
                let zones = PALM_STATE.lock().unwrap().zones.clone();
                assert!(hit_test_zones(&zones, POINT { x: 60, y: 60 }));
                assert!(!hit_test_zones(&zones, POINT { x: 650, y: 60 }));
            }
            assert_eq!(destroy_palm_rejection_delay_zone(zone_id), S_OK);
            assert_eq!(NtCloseCompositionInputSink(vis.sink), STATUS_SUCCESS);
            assert_eq!(NtCloseCompositionInputSink(vp_vis.sink), STATUS_SUCCESS);
        }
    }

    #[test]
    fn delay_zone_state_machine_bounds_buffering_and_flushes_on_timeout_or_outside_touch() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();

        unsafe {
            let (hwnd, cls) = make_window("Palm294UnitWnd", 100, 100, 600, 450);
            let sink = create_window_sink(hwnd);
            // Local rect [0, 0, 80, 80] -> screen rect [100, 100, 180, 180].
            let local_rect = RECT::new(0, 0, 80, 80);
            let zone_id = NtUserCreatePalmRejectionDelayZone(
                sink,
                &local_rect,
                null_mut(),
                null(),
                FALSE,
            );
            assert_ne!(zone_id, 0);

            let dispatched = Arc::new(AtomicUsize::new(0));
            let bump = |ctr: &Arc<AtomicUsize>| {
                let c = ctr.clone();
                Box::new(move || {
                    c.fetch_add(1, Ordering::SeqCst);
                }) as Box<dyn FnOnce() + Send>
            };

            let touch_dev = 0x5a00_0004usize;
            let pen_dev = 0x5a00_0008usize;
            let in_pt = POINT { x: 130, y: 130 };
            let out_pt = POINT { x: 650, y: 130 };

            // 1. Before any pen activity -> touch dispatches immediately.
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 2,
                        flags: POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 1);
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 2,
                        flags: POINTER_FLAG_UP,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 2);

            // 2. Prime pen presence (pen DOWN + UP).
            assert_eq!(
                run_frame(
                    pen_dev,
                    true,
                    &[PalmContact {
                        pointer_id: 3,
                        flags: POINTER_FLAG_NEW | POINTER_FLAG_INRANGE | POINTER_FLAG_DOWN,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(
                run_frame(
                    pen_dev,
                    true,
                    &[PalmContact {
                        pointer_id: 3,
                        flags: POINTER_FLAG_UP,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 4);

            // 3. Palm touch DOWN + UPDATE inside zone -> buffered; pen arrival suppresses palm!
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 4,
                        flags: POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::Buffer
            );
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 4,
                        flags: POINTER_FLAG_INRANGE,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::Buffer
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 4);

            // Pen arrives -> suppresses buffered palm contacts (dispatched only increments for pen).
            assert_eq!(
                run_frame(
                    pen_dev,
                    true,
                    &[PalmContact {
                        pointer_id: 5,
                        flags: POINTER_FLAG_NEW | POINTER_FLAG_INRANGE | POINTER_FLAG_DOWN,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 5);
            assert!(is_contact_suppressed(touch_dev, 4));

            // Subsequent palm touch UP is also suppressed; pen UP returns state to Idle.
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 4,
                        flags: POINTER_FLAG_UP,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::Suppressed
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 5);
            assert!(!is_contact_suppressed(touch_dev, 4));
            assert_eq!(
                run_frame(
                    pen_dev,
                    true,
                    &[PalmContact {
                        pointer_id: 5,
                        flags: POINTER_FLAG_UP,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 6);

            // 4. Touch inside zone -> buffered -> second touch OUTSIDE zone flushes immediately.
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 6,
                        flags: POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::Buffer
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 6);
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 7,
                        flags: POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE,
                        pixel: out_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 8);
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[
                        PalmContact {
                            pointer_id: 6,
                            flags: POINTER_FLAG_UP,
                            pixel: in_pt
                        },
                        PalmContact {
                            pointer_id: 7,
                            flags: POINTER_FLAG_UP,
                            pixel: out_pt
                        },
                    ],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 9);

            // 5. Intentional touch inside zone -> buffered, then flushed after 175 ms deadline.
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 8,
                        flags: POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::Buffer
            );
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 8,
                        flags: POINTER_FLAG_UP,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::Buffer
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), 9);
            assert!(!flush_expired_delay_zones());
            assert!(next_delay_deadline_ms().is_some());
            std::thread::sleep(Duration::from_millis(DELAY_THRESHOLD_MS + 25));
            assert!(flush_expired_delay_zones());
            assert_eq!(dispatched.load(Ordering::SeqCst), 11);
            assert!(next_delay_deadline_ms().is_none());

            // 6. Bounded buffering: filling MAX_BUFFERED_FRAMES flushes immediately.
            let base = dispatched.load(Ordering::SeqCst);
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 9,
                        flags: POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::Buffer
            );
            for _ in 1..MAX_BUFFERED_FRAMES {
                assert_eq!(
                    run_frame(
                        touch_dev,
                        false,
                        &[PalmContact {
                            pointer_id: 9,
                            flags: POINTER_FLAG_INRANGE,
                            pixel: in_pt
                        }],
                        bump(&dispatched),
                    ),
                    FramePlan::Buffer
                );
            }
            assert_eq!(dispatched.load(Ordering::SeqCst), base);
            assert_eq!(
                run_frame(
                    touch_dev,
                    false,
                    &[PalmContact {
                        pointer_id: 9,
                        flags: POINTER_FLAG_UP,
                        pixel: in_pt
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), base + MAX_BUFFERED_FRAMES + 1);
            assert!(next_delay_deadline_ms().is_none());

            // Cleanup.
            assert_eq!(NtUserDestroyPalmRejectionDelayZone(zone_id), TRUE);
            assert_eq!(NtCloseCompositionInputSink(sink), STATUS_SUCCESS);
            let _ = window::DestroyWindow(hwnd);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
            let _ = message::PeekMessageW(null_mut(), null_mut(), 0, 0, message::PM_NOREMOVE);
        }
    }

    #[test]
    fn blocked_consumer_wakes_on_earlier_deadline_and_revalidates_destroyed_hwnd() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();

        unsafe {
            let touch_dev = input::CreateSyntheticPointerDevice(PT_TOUCH, 2, FEEDBACK_NONE);
            let pen_dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, FEEDBACK_NONE);
            assert_ne!(touch_dev, 0);
            assert_ne!(pen_dev, 0);

            // 1. Delayed HWND destruction revalidation: buffer a gesture frame,
            // destroy the HWND before 175ms elapses, then flush and verify no
            // messages are delivered to the dead window.
            let (temp_hwnd, temp_cls) = make_window("Palm294DestroyWnd", 60, 60, 220, 220);
            let gc: [u32; 3] = [4, 0x06, 0]; // GID_PAN
            assert_eq!(
                input::SetGestureConfig(temp_hwnd, 0, 1, gc.as_ptr().cast(), 12),
                TRUE
            );
            // Prime pen presence on temp_hwnd.
            let pen_down = build_pen_pti(1, 100, 100, PF_DOWN | PF_INRANGE | PF_INCONTACT, 512);
            let pen_up = build_pen_pti(1, 100, 100, PF_UP, 0);
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, pen_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(pen_dev, pen_up.as_ptr(), 1),
                TRUE
            );
            let mut m = MSG::default();
            while message::PeekMessageW(&mut m, temp_hwnd, 0x0245, 0x024A, message::PM_REMOVE)
                != FALSE
            {}

            let temp_sink = create_window_sink(temp_hwnd);
            let local_rect = RECT::new(0, 0, 120, 120);
            let temp_zone = NtUserCreatePalmRejectionDelayZone(
                temp_sink,
                &local_rect,
                null_mut(),
                null(),
                FALSE,
            );
            assert_ne!(temp_zone, 0);

            let t_down = build_touch_pti(1, 100, 100, PF_DOWN | PF_INRANGE | PF_INCONTACT);
            let t_up = build_touch_pti(1, 100, 100, PF_UP);
            assert_eq!(
                input::InjectSyntheticPointerInput(touch_dev, t_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(touch_dev, t_up.as_ptr(), 1),
                TRUE
            );
            assert!(next_delay_deadline_ms().is_some());
            // Destroy window before the 175ms deadline expires.
            assert_eq!(window::DestroyWindow(temp_hwnd), TRUE);
            assert_eq!(NtUserDestroyPalmRejectionDelayZone(temp_zone), TRUE);
            assert_eq!(NtCloseCompositionInputSink(temp_sink), STATUS_SUCCESS);
            assert_eq!(class::UnregisterClassW(temp_cls.as_ptr(), null_mut()), TRUE);

            std::thread::sleep(Duration::from_millis(DELAY_THRESHOLD_MS + 25));
            let _ = flush_expired_delay_zones();
            assert_eq!(
                message::PeekMessageW(&mut m, null_mut(), WM_GESTURE, WM_GESTURE, message::PM_REMOVE),
                FALSE
            );

            // 2. Blocked consumer queue wake when delay deadline becomes earlier:
            // worker blocks in GetMessageW(WM_GESTURE..WM_GESTURE) with INFINITE
            // wait; main thread injects a delayed touch frame inside the zone and
            // verifies the worker wakes and receives WM_GESTURE after ~175 ms.
            let (ready_tx, ready_rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let (hwnd, cls) = make_window("Palm294WakeWnd", 120, 120, 260, 260);
                let gc: [u32; 3] = [4, 0x06, 0];
                assert_eq!(
                    input::SetGestureConfig(hwnd, 0, 1, gc.as_ptr().cast(), 12),
                    TRUE
                );
                let sink = create_window_sink(hwnd);
                let zrect = RECT::new(0, 0, 140, 140);
                let zid = NtUserCreatePalmRejectionDelayZone(
                    sink,
                    &zrect,
                    null_mut(),
                    null(),
                    FALSE,
                );
                assert_ne!(zid, 0);
                let mut msg = MSG::default();
                while message::PeekMessageW(
                    &mut msg,
                    hwnd,
                    WM_GESTURE,
                    WM_GESTURE,
                    message::PM_REMOVE,
                ) != FALSE
                {}
                ready_tx.send(()).unwrap();

                assert_eq!(
                    message::GetMessageW(&mut msg, hwnd, WM_GESTURE, WM_GESTURE),
                    TRUE
                );
                let got_at = Instant::now();
                assert_eq!(msg.message, WM_GESTURE);
                assert_eq!(
                    input::CloseGestureInfoHandle(msg.lparam as usize),
                    TRUE
                );
                while message::PeekMessageW(
                    &mut msg,
                    hwnd,
                    WM_GESTURE,
                    WM_GESTURE,
                    message::PM_REMOVE,
                ) != FALSE
                {
                    assert_eq!(
                        input::CloseGestureInfoHandle(msg.lparam as usize),
                        TRUE
                    );
                }

                assert_eq!(NtUserDestroyPalmRejectionDelayZone(zid), TRUE);
                assert_eq!(NtCloseCompositionInputSink(sink), STATUS_SUCCESS);
                assert_eq!(window::DestroyWindow(hwnd), TRUE);
                assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
                got_at
            });

            ready_rx.recv().unwrap();
            std::thread::sleep(Duration::from_millis(30));
            let injected_at = Instant::now();
            let d = build_touch_pti(2, 160, 160, PF_DOWN | PF_INRANGE | PF_INCONTACT);
            let u = build_touch_pti(2, 160, 160, PF_UP);
            assert_eq!(
                input::InjectSyntheticPointerInput(touch_dev, d.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                input::InjectSyntheticPointerInput(touch_dev, u.as_ptr(), 1),
                TRUE
            );
            let received_at = worker.join().unwrap();
            let elapsed = received_at.saturating_duration_since(injected_at);
            assert!(
                elapsed >= Duration::from_millis(140),
                "delayed gesture arrived too early: {elapsed:?}"
            );
            assert!(
                elapsed < Duration::from_secs(3),
                "blocked consumer wake stalled: {elapsed:?}"
            );

            input::DestroySyntheticPointerDevice(pen_dev);
            input::DestroySyntheticPointerDevice(touch_dev);
        }
    }

    #[test]
    fn retirement_on_window_destroy_thread_exit_device_removal_and_display_change_releases_queues_and_state() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();

        unsafe {
            let (hwnd, cls) = make_window("Palm294RetireWnd", 80, 80, 260, 260);
            let sink = create_window_sink(hwnd);
            let local_rect = RECT::new(0, 0, 120, 120);
            let zone_id = NtUserCreatePalmRejectionDelayZone(
                sink,
                &local_rect,
                null_mut(),
                null(),
                FALSE,
            );
            assert_ne!(zone_id, 0);

            let touch_dev = 0x5a00_0104usize;
            let pen_dev = 0x5a00_0108usize;
            let in_pt = POINT { x: 110, y: 110 };
            let dispatched = Arc::new(AtomicUsize::new(0));
            let bump = |ctr: &Arc<AtomicUsize>| {
                let c = ctr.clone();
                Box::new(move || {
                    c.fetch_add(1, Ordering::SeqCst);
                }) as Box<dyn FnOnce() + Send>
            };

            // Prime pen presence.
            assert_eq!(
                run_frame(
                    pen_dev,
                    true,
                    &[PalmContact {
                        pointer_id: 2,
                        flags: POINTER_FLAG_NEW | POINTER_FLAG_INRANGE | POINTER_FLAG_DOWN,
                        pixel: in_pt,
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(
                run_frame(
                    pen_dev,
                    true,
                    &[PalmContact {
                        pointer_id: 2,
                        flags: POINTER_FLAG_UP,
                        pixel: in_pt,
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );

            // 1. Buffered DOWN + UP suppressed by pen arrival must not leak suppressed_contacts.
            let down_c = [PalmContact {
                pointer_id: 10,
                flags: POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE,
                pixel: in_pt,
            }];
            let up_c = [PalmContact {
                pointer_id: 10,
                flags: POINTER_FLAG_UP,
                pixel: in_pt,
            }];
            assert_eq!(
                run_frame(touch_dev, false, &down_c, bump(&dispatched)),
                FramePlan::Buffer
            );
            assert_eq!(
                run_frame(touch_dev, false, &up_c, bump(&dispatched)),
                FramePlan::Buffer
            );
            assert_eq!(buffered_count_for_test(), 2);
            let before_pen = dispatched.load(Ordering::SeqCst);
            assert_eq!(
                run_frame(
                    pen_dev,
                    true,
                    &[PalmContact {
                        pointer_id: 11,
                        flags: POINTER_FLAG_NEW | POINTER_FLAG_INRANGE | POINTER_FLAG_DOWN,
                        pixel: in_pt,
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );
            assert_eq!(dispatched.load(Ordering::SeqCst), before_pen + 1);
            assert_eq!(buffered_count_for_test(), 0);
            assert_eq!(suppressed_count_for_test(), 0);
            assert_eq!(
                run_frame(
                    pen_dev,
                    true,
                    &[PalmContact {
                        pointer_id: 11,
                        flags: POINTER_FLAG_UP,
                        pixel: in_pt,
                    }],
                    bump(&dispatched),
                ),
                FramePlan::DispatchNow
            );

            // 2. Device removal and display change drop buffered frames without dispatching.
            let q = message::current_queue();
            let base_refs = Arc::strong_count(&q);
            let eval_down = evaluate_frame(false, &down_c);
            let before_retire = dispatched.load(Ordering::SeqCst);
            commit_buffered(
                touch_dev,
                &down_c,
                &eval_down,
                vec![(hwnd as usize, Arc::clone(&q))],
                bump(&dispatched),
            )
            .finish();
            assert_eq!(buffered_count_for_test(), 1);
            assert_eq!(Arc::strong_count(&q), base_refs + 1);
            retire_device(touch_dev).finish();
            assert_eq!(buffered_count_for_test(), 0);
            assert!(next_delay_deadline_ms().is_none());
            assert_eq!(Arc::strong_count(&q), base_refs);
            assert_eq!(dispatched.load(Ordering::SeqCst), before_retire);

            let eval_down2 = evaluate_frame(false, &down_c);
            commit_buffered(
                touch_dev,
                &down_c,
                &eval_down2,
                vec![(hwnd as usize, Arc::clone(&q))],
                bump(&dispatched),
            )
            .finish();
            assert_eq!(buffered_count_for_test(), 1);
            assert_eq!(Arc::strong_count(&q), base_refs + 1);
            on_display_changed().finish();
            assert_eq!(buffered_count_for_test(), 0);
            assert!(next_delay_deadline_ms().is_none());
            assert_eq!(Arc::strong_count(&q), base_refs);
            assert_eq!(dispatched.load(Ordering::SeqCst), before_retire);

            // 3. Target window destruction retires buffered frames & releases queue Arc
            // even when active contacts are already empty (DOWN + UP both buffered).
            let eval_down3 = evaluate_frame(false, &down_c);
            let eval_up3 = evaluate_frame(false, &up_c);
            commit_buffered(
                touch_dev,
                &down_c,
                &eval_down3,
                vec![(hwnd as usize, Arc::clone(&q))],
                bump(&dispatched),
            )
            .finish();
            commit_buffered(
                touch_dev,
                &up_c,
                &eval_up3,
                vec![(hwnd as usize, Arc::clone(&q))],
                bump(&dispatched),
            )
            .finish();
            assert_eq!(buffered_count_for_test(), 2);
            assert_eq!(Arc::strong_count(&q), base_refs + 2);
            on_window_destroyed(hwnd as usize, &[]).finish();
            assert_eq!(buffered_count_for_test(), 0);
            assert!(next_delay_deadline_ms().is_none());
            assert_eq!(Arc::strong_count(&q), base_refs);
            assert_eq!(dispatched.load(Ordering::SeqCst), before_retire);

            // 4. Thread exit prunes buffered frames targeting that thread's queue.
            let eval_down4 = evaluate_frame(false, &down_c);
            commit_buffered(
                touch_dev,
                &down_c,
                &eval_down4,
                vec![(hwnd as usize, Arc::clone(&q))],
                bump(&dispatched),
            )
            .finish();
            assert_eq!(buffered_count_for_test(), 1);
            assert_eq!(Arc::strong_count(&q), base_refs + 1);
            on_thread_exit(q.tid);
            assert_eq!(buffered_count_for_test(), 0);
            assert!(next_delay_deadline_ms().is_none());
            assert_eq!(Arc::strong_count(&q), base_refs);
            assert_eq!(dispatched.load(Ordering::SeqCst), before_retire);

            // Cleanup (zone already removed by on_thread_exit above).
            retire_device(touch_dev).finish();
            assert_eq!(NtUserDestroyPalmRejectionDelayZone(zone_id), FALSE);
            assert_eq!(NtCloseCompositionInputSink(sink), STATUS_SUCCESS);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        }
    }
}
