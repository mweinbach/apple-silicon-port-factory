//! Guest-local Win64 `win32u.dll` Interactive Control (Surface Dial / System
//! Multi-Axis Controller) syscalls, matching `user32.dll` private `-noname`
//! ordinal aliases (`#2588`, `#2589`, `#2590`, `#2592`, `#2593`, `#2594`, `#2609`), and genuine
//! guest device, report, focus, and background-access routing (`win32u::dial319`).
//!
//! # Implemented exports
//! - `win32u!NtUserGetInteractiveControlDeviceInfo(device_id: u32, device_info: *mut u8) -> BOOL`
//!   and `user32!#2590` (`-noname` `GetInteractiveControlDeviceInfo`, direct alias):
//!   rejects `NULL` with `ERROR_INVALID_PARAMETER (87)`, enforces Win64 4-byte
//!   alignment and checked writable guest memory for the 40-byte (`0x28`)
//!   `INTERACTIVE_CONTROL_DEVICE_INFO` payload (`ERROR_NOACCESS = 998` on fault),
//!   returns `FALSE` preserving `LastError` for unknown/removed devices, and on
//!   success encodes live device ID, bounding `RECT`, button count, dial count,
//!   haptics status (`1` with no haptics controller), and waveform count (`0`).
//! - `win32u!NtUserGetInteractiveControlInfo(id: u32, info: *mut u8) -> BOOL`
//!   and `user32!#2589` (`-noname` `GetInteractiveControlInfo`, direct alias):
//!   rejects `id == 0 || info == NULL` with `ERROR_INVALID_PARAMETER (87)`,
//!   enforces Win64 4-byte alignment and checked writable guest memory for the
//!   28-byte (`0x1C`) `INTERACTIVE_CONTROL_INFO` payload (`ERROR_NOACCESS = 998`),
//!   splits `LOWORD(id) = device_id`, `HIWORD(id) = report_id`, applies window
//!   DPI physical-to-logical conversion outside locks, and writes the 28-byte
//!   report state atomically.
//! - `win32u!NtUserInteractiveControlQueryUsage(id: u32, link_collection_id: u16,
//!   usage_page: u16, usage: u16, value: *mut i32) -> BOOL`
//!   and `user32!#2593` (`-noname` `InteractiveControlQueryUsage`, direct alias):
//!   probes the 4-byte output pointer with checked unaligned read/write I/O
//!   (`ERROR_NOACCESS = 998` on null/unmapped/read-only/guard fault, allowing
//!   unaligned writable buffers per retail `0x2a2095`), resolves `(device_id,
//!   report_id)` and matching `(link_collection_id, usage_page, usage)` on the
//!   genuine HID input report, computes the HID scaled usage value, and writes
//!   the 4-byte little-endian `i32` result.
//! - `win32u!NtUserSetInteractiveControlFocus(device_id: u32, promotion_type: u32,
//!   hwnd: HWND) -> BOOL`
//!   and `user32!#2592` (`-noname` `SetInteractiveControlFocus`, direct alias):
//!   validates non-null `hwnd` (`ERROR_INVALID_WINDOW_HANDLE = 1400`), updates
//!   genuine guest routing target and `promotion_type` (`0` = app messages
//!   `0x02E8..=0x02F5`, `1` = scroll, `2` = zoom via the process's wheel
//!   or hotkey settings) on the matching live device(s) (or all devices + defaults
//!   when `LOWORD(device_id) == 0`), and posts `WM_INTERACTIVECONTROL_LOSTFOCUS`
//!   (`0x02EC`) / `WM_INTERACTIVECONTROL_GOTFOCUS` (`0x02EB`) outside all locks.
//! - `win32u!NtUserAcquireInteractiveControlBackgroundAccess(device_id: u32,
//!   message: u32, hwnd: HWND) -> BOOL`
//!   and `user32!#2588` (`-noname` `AcquireInteractiveControlBackgroundAccess`,
//!   direct alias): validates non-null `hwnd` (`ERROR_INVALID_WINDOW_HANDLE`),
//!   validates `message == 0 || (0x02E8..=0x02F9)` (`ERROR_INVALID_PARAMETER = 87`),
//!   ORs or replaces the background-access message bitmask on matching device(s)
//!   (and manager defaults when `device_id == 0`), and genuinely promotes the
//!   background window to focus (`promotion_type = 0`) when a matching input
//!   event arrives via `NtUserInjectDeviceInput`.
//! - `win32u!NtUserSendInteractiveControlHapticsReport` / `user32!#2591` is
//!   intentionally left unsupported (no genuine guest HID haptics output
//!   consumer exists).
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images:
//! - Windows 11 `10.0.26100.863` `win32kbase.sys` (`6D76500C9E5AA59812CC93815DB95EA2`):
//!   - `RIMIsInteractiveCtrl` (`0x199f40`): requires TLC UsagePage `0x01`
//!     (Generic Desktop) and Usage `0x0E` (System Multi-Axis Controller).
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` (`AD4A432B6CF0B6268BFD5143A39F4EFA`):
//!   - `NtUserGetInteractiveControlDeviceInfo` (`0x29f8c0`) ->
//!     `InteractiveControlManager::GetDeviceInfo` (`0x2dcda8`): `NULL` -> `0x57`,
//!     `ProbeForWrite(0x28, 4)`, 40-byte layout (`+0x00` id, `+0x04..+0x14`
//!     RECT default `0,0,5800,5800`, `+0x14` button_count, `+0x18` dial_count,
//!     `+0x1c` 0, `+0x20` 1 when no haptics controller, `+0x24` waveform_count 0).
//!   - `NtUserGetInteractiveControlInfo` (`0x29f9d0`) ->
//!     `InteractiveControlManager::GetReportInfo` (`0x2dd364`): `id == 0 ||
//!     info == NULL` -> `0x57`, `ProbeForWrite(0x1c, 4)`, 28-byte layout
//!     (`+0x00` 0, `+0x04..+0x0c` location x/y, `+0x0c..+0x14` raw x/y,
//!     `+0x14` state flags, `+0x18` rotation delta), `PhysicalToLogicalDPIPoint`.
//!   - `NtUserInteractiveControlQueryUsage` (`0x2a2040`) ->
//!     `InteractiveControlManager::GetReportExtendedUsage` (`0x2dd180`) ->
//!     `0x2e3818`: args `(id: u32, link_collection_id: u16, usage_page: u16,
//!     usage: u16, value: *mut i32)` (verified via TraceLogging metadata
//!     `0x35629d` and `HidP_GetScaledUsageValue` call at `0x2e38ab`).
//!   - `NtUserSetInteractiveControlFocus` (`0x15eb70`) -> `0x15ec70` ->
//!     `0x2e0a00`: args `(device_id: u32, promotion_type: u32, hwnd: HWND)`,
//!     `ValidateHwnd`, emits `0x02EC` (lost focus) / `0x02EB` (got focus).
//!   - `NtUserAcquireInteractiveControlBackgroundAccess` (`0x2633d0`) ->
//!     `0x2628fc` -> `0x2e09b0`: args `(device_id: u32, message: u32, hwnd: HWND)`,
//!     `ValidateHwnd` before message range check `0 || 0x2e8..=0x2f9`.
//!   - `OnDeviceAttach` (`0x2dd550`) -> `Initialize` (`0x2e02f8`) ->
//!     `ParseCapabilities` (`0x2e3438`): max 5 devices, requires >= 1 Dial
//!     (`0x01/0x37`) and >= 1 Button (`0x09/*`).
//!   - `OnInputReport` (`0x25c97c`) -> `0x25ca28` -> `ParseInputReport`
//!     (`0x261330`), `DetectChange` (`0x15e074`), `ResolveTarget` (`0x2e0cb0`),
//!     `GenerateMessage` (`0x25914c`), `PostMessages` (`0x2e0e14`),
//!     `DefaultInputHandler` (`0x15da14`, `0x2e1050`).
//! - Retail `user32.dll` (`10240`, `26100`, `28000`) & `win32u.dll`:
//!   - Win10 `10240` (`reference-grafymqd/user32.dll`): `#2588..#2593` are
//!     empty (`RVA 0`), zero ordinal collision.
//!   - Win11 (`reference-ke1f8san`, `reference-s4sfy981`, `reference-e2upfpup`):
//!     `#2588`, `#2589`, `#2590`, `#2592`, `#2593` are direct `-noname` tail
//!     jumps to the corresponding `win32u!NtUser*` syscalls.
//!
//! # Lock ordering
//! `DIAL_STATE` is strictly a leaf lock (`INPUT_DEVICES -> DIAL_STATE`). It is
//! never held across `user32::window`, `user32::message`, `user32::input`, or
//! any guest callback.

use crate::kernel32::memory;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::input::ext::{InputInjectionValue, UsageProperties};
use crate::user32::{message, set_error, window, LPARAM, POINT, WPARAM};
use std::collections::VecDeque;
use std::mem::{offset_of, size_of};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Instant;

mod rotation324;
pub use rotation324::NtUserSetInteractiveCtrlRotationAngle;

const DEVICE_INFO_SIZE: usize = 0x28; // 40 bytes
const CONTROL_INFO_SIZE: usize = 0x1C; // 28 bytes

// Retail `win32kbase!RIMIsInteractiveCtrl` (`0x199f40`).
const HID_PAGE_GENERIC_DESKTOP: u16 = 0x01;
const HID_USAGE_INTERACTIVE_CONTROL: u16 = 0x0E;
const HID_USAGE_X: u16 = 0x30;
const HID_USAGE_Y: u16 = 0x31;
const HID_USAGE_DIAL: u16 = 0x37;
const HID_PAGE_BUTTON: u16 = 0x09;
const HID_PAGE_DIGITIZER: u16 = 0x0D;
const HID_USAGE_TOUCH: u16 = 0x33;
const HID_USAGE_WIDTH: u16 = 0x48;
const HID_USAGE_HEIGHT: u16 = 0x49;

// Interactive Control window message range (`win32kfull` `0x26343b`, `0x2e0e84`).
const WM_IC_BASE: u32 = 0x02E8;
const WM_IC_LAST: u32 = 0x02F9;
const WM_IC_ALL_MASK: u32 = 0x0003_FFFF; // 18 bits: 0x02E8..=0x02F9
const WM_IC_POST_COUNT: u32 = 17; // retail `0x2e0e6b`: 0x02E8..=0x02F8

const WM_IC_GOTFOCUS: u32 = WM_IC_BASE + 3; // 0x02EB
const WM_IC_LOSTFOCUS: u32 = WM_IC_BASE + 4; // 0x02EC

// Change / message bit flags (`win32kfull!Device_DetectChange` `0x15e074`).
const BIT_TOUCH_DOWN: u32 = 1 << 0; // 0x02E8
const BIT_TOUCH_UP: u32 = 1 << 1; // 0x02E9
const BIT_BTN2_UP: u32 = 1 << 5; // 0x02ED
const BIT_BTN2_DOWN: u32 = 1 << 6; // 0x02EE
const BIT_ROTATION: u32 = 1 << 7; // 0x02EF
const BIT_BTN1_UP: u32 = 1 << 8; // 0x02F0
const BIT_BTN1_DOWN: u32 = 1 << 9; // 0x02F1
const BIT_CONTACT_ENTER: u32 = 1 << 10; // 0x02F2
const BIT_CONTACT_EXIT: u32 = 1 << 11; // 0x02F3
const BIT_CONTACT_MOVE: u32 = 1 << 12; // 0x02F4

// `INTERACTIVE_CONTROL_INFO.flags` (`+0x14`, retail `0x2e3644`).
const STATE_TOUCH: u32 = 0x01;
const STATE_ON_SCREEN: u32 = 0x02;
const STATE_BUTTON_1: u32 = 0x04;
const STATE_BUTTON_3: u32 = 0x10;
const STATE_BUTTON_4: u32 = 0x20;
const STATE_BUTTON_5: u32 = 0x40;
const STATE_BUTTON_2: u32 = 0x80;

// Retail defaults & bounds (`win32kfull` `0x2dd5fc`, `0x2e3614`, `0x2dfc3a`).
const MAX_INTERACTIVE_CONTROL_DEVICES: usize = 5;
const MAX_DEVICE_USAGES: usize = 256;
const MAX_QUEUED_INPUTS: usize = 64;
const MAX_REPORT_VALUES: usize = 256;
const INPUT_TTL_MS: u128 = 5000;
const DEFAULT_BOUNDS_HIMETRIC: i32 = 0x16A8; // 5800 (58.00 mm Surface Dial)


#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)]
struct InteractiveControlDeviceInfoLayout {
    id: u32,
    rect_left: i32,
    rect_top: i32,
    rect_right: i32,
    rect_bottom: i32,
    button_count: u32,
    dial_count: u32,
    reserved: u32,
    haptics_status: u32,
    haptics_waveform_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)]
struct InteractiveControlInfoLayout {
    reserved: u32,
    x: i32,
    y: i32,
    raw_x: i32,
    raw_y: i32,
    flags: u32,
    rotation_delta: i32,
}

const _: () = {
    assert!(size_of::<InteractiveControlDeviceInfoLayout>() == DEVICE_INFO_SIZE);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, id) == 0x00);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, rect_left) == 0x04);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, rect_top) == 0x08);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, rect_right) == 0x0C);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, rect_bottom) == 0x10);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, button_count) == 0x14);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, dial_count) == 0x18);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, reserved) == 0x1C);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, haptics_status) == 0x20);
    assert!(offset_of!(InteractiveControlDeviceInfoLayout, haptics_waveform_count) == 0x24);

    assert!(size_of::<InteractiveControlInfoLayout>() == CONTROL_INFO_SIZE);
    assert!(offset_of!(InteractiveControlInfoLayout, reserved) == 0x00);
    assert!(offset_of!(InteractiveControlInfoLayout, x) == 0x04);
    assert!(offset_of!(InteractiveControlInfoLayout, y) == 0x08);
    assert!(offset_of!(InteractiveControlInfoLayout, raw_x) == 0x0C);
    assert!(offset_of!(InteractiveControlInfoLayout, raw_y) == 0x10);
    assert!(offset_of!(InteractiveControlInfoLayout, flags) == 0x14);
    assert!(offset_of!(InteractiveControlInfoLayout, rotation_delta) == 0x18);
};

#[derive(Clone)]
struct WindowRef {
    hwnd: usize,
    weak: Weak<window::Window>,
}

impl WindowRef {
    fn is_likely_live(&self) -> bool {
        self.hwnd != 0 && self.weak.strong_count() > 0
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ControlState {
    x: i32,
    y: i32,
    raw_x: i32,
    raw_y: i32,
    flags: u32,
    rotation_delta: i32,
}

#[derive(Clone)]
struct InputRecord {
    report_id: u16,
    created: Instant,
    target: Option<WindowRef>,
    state: ControlState,
    has_raw_report: bool,
    raw_values: Vec<InputInjectionValue>,
}

#[derive(Clone, Copy, Debug)]
struct DeviceBounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Default for DeviceBounds {
    fn default() -> Self {
        Self {
            left: 0,
            top: 0,
            right: DEFAULT_BOUNDS_HIMETRIC,
            bottom: DEFAULT_BOUNDS_HIMETRIC,
        }
    }
}

struct DialDevice {
    ext_handle: usize,
    live: Weak<()>,
    ic_id: u16,
    bounds: DeviceBounds,
    button_count: u32,
    dial_count: u32,
    rotation_resolution: i32,
    rotation_acc: i32,
    usages: Vec<UsageProperties>,
    focus: Option<WindowRef>,
    promotion_type: u32,
    bg: Option<WindowRef>,
    bg_mask: u32,
    inputs: VecDeque<InputRecord>,
}

impl DialDevice {
    fn is_live(&self) -> bool {
        self.live.upgrade().is_some()
    }

    fn focus_hwnd(&self) -> usize {
        self.focus.as_ref().map_or(0, |w| w.hwnd)
    }

    fn bg_hwnd(&self) -> usize {
        self.bg.as_ref().map_or(0, |w| w.hwnd)
    }

    fn latest_input(&self) -> Option<&InputRecord> {
        self.inputs.back()
    }

    fn push_input(&mut self, record: InputRecord) {
        let now = record.created;
        // Mirror retail `TrimQueue_0x2dfbec`: drop expired entries (> 5000 ms)
        // while keeping bounded history and always retaining the newest record.
        while self.inputs.len() >= MAX_QUEUED_INPUTS {
            self.inputs.pop_front();
        }
        while !self.inputs.is_empty() {
            let expired = self.inputs.front().is_some_and(|r| {
                now.saturating_duration_since(r.created).as_millis() >= INPUT_TTL_MS
            });
            if expired {
                self.inputs.pop_front();
            } else {
                break;
            }
        }
        self.inputs.push_back(record);
    }
}

struct PendingPost {
    target: WindowRef,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
}

struct DialManager {
    next_device_id: u16,
    next_report_id: u16,
    default_focus: Option<WindowRef>,
    default_promotion_type: u32,
    default_rotation_resolution: i32,
    default_bg: Option<WindowRef>,
    default_bg_mask: u32,
    devices: Vec<DialDevice>,
}

impl DialManager {
    fn new() -> Self {
        Self {
            next_device_id: 1,
            next_report_id: 1,
            default_focus: None,
            default_promotion_type: 1, // retail `InteractiveControlManager::ctor` `0x1600c6`
            default_rotation_resolution: 0,
            default_bg: None,
            default_bg_mask: 0,
            devices: Vec::new(),
        }
    }

    fn prune_dead(&mut self) {
        self.devices.retain(|d| d.is_live());
        if self
            .default_focus
            .as_ref()
            .is_some_and(|w| !w.is_likely_live())
        {
            self.default_focus = None;
        }
        if self
            .default_bg
            .as_ref()
            .is_some_and(|w| !w.is_likely_live())
        {
            self.default_bg = None;
            self.default_bg_mask = 0;
        }
        for dev in &mut self.devices {
            if dev.focus.as_ref().is_some_and(|w| !w.is_likely_live()) {
                dev.focus = None;
            }
            if dev.bg.as_ref().is_some_and(|w| !w.is_likely_live()) {
                dev.bg = None;
                dev.bg_mask = 0;
            }
        }
    }

    fn alloc_device_id(&mut self) -> Option<u16> {
        for _ in 0..u16::MAX {
            let cand = self.next_device_id;
            self.next_device_id = self.next_device_id.wrapping_add(1);
            if self.next_device_id == 0 {
                self.next_device_id = 1;
            }
            if cand != 0 && !self.devices.iter().any(|d| d.ic_id == cand) {
                return Some(cand);
            }
        }
        None
    }

    fn alloc_report_id(&mut self) -> u16 {
        let id = if self.next_report_id == 0 {
            1
        } else {
            self.next_report_id
        };
        let next = id.wrapping_add(1);
        self.next_report_id = if next == 0 { 1 } else { next };
        id
    }

    fn set_focus_locked(
        &mut self,
        device_id: u16,
        promotion_type: u32,
        target: Option<WindowRef>,
        posts: &mut Vec<PendingPost>,
    ) {
        let new_hwnd = target.as_ref().map_or(0, |w| w.hwnd);
        let now = Instant::now();
        let dev_count = self.devices.len();
        for idx in 0..dev_count {
            let ic_id = self.devices[idx].ic_id;
            if device_id != 0 && ic_id != device_id {
                continue;
            }
            let old_focus = self.devices[idx].focus.clone();
            let old_hwnd = old_focus.as_ref().map_or(0, |w| w.hwnd);
            let old_promo = self.devices[idx].promotion_type;

            if old_hwnd != new_hwnd {
                // Retail `Device_SetFocus` (`0x2e0a41..0x2e0b58`):
                // emit LOSTFOCUS (`0x02EC`) to previous target if an input exists,
                // create a new snapshot input for the new target, and emit GOTFOCUS (`0x02EB`).
                if let Some(prev) = self.devices[idx].latest_input().cloned() {
                    if let Some(old_ref) = old_focus.filter(|w| w.is_likely_live()) {
                        if old_promo == 0 || old_promo >= 3 {
                            posts.push(PendingPost {
                                target: old_ref,
                                msg: WM_IC_LOSTFOCUS,
                                wparam: make_wparam(ic_id, prev.report_id),
                                lparam: 0,
                            });
                        }
                    }
                    let report_id = self.alloc_report_id();
                    self.devices[idx].push_input(InputRecord {
                        report_id,
                        created: now,
                        target: target.clone(),
                        state: prev.state,
                        has_raw_report: false,
                        raw_values: Vec::new(),
                    });
                    if let Some(new_ref) = target.clone().filter(|w| w.is_likely_live()) {
                        if promotion_type == 0 || promotion_type >= 3 {
                            posts.push(PendingPost {
                                target: new_ref,
                                msg: WM_IC_GOTFOCUS,
                                wparam: make_wparam(ic_id, report_id),
                                lparam: 0,
                            });
                        }
                    }
                } else {
                    let report_id = self.alloc_report_id();
                    self.devices[idx].push_input(InputRecord {
                        report_id,
                        created: now,
                        target: target.clone(),
                        state: ControlState::default(),
                        has_raw_report: false,
                        raw_values: Vec::new(),
                    });
                    if let Some(new_ref) = target.clone().filter(|w| w.is_likely_live()) {
                        if promotion_type == 0 || promotion_type >= 3 {
                            posts.push(PendingPost {
                                target: new_ref,
                                msg: WM_IC_GOTFOCUS,
                                wparam: make_wparam(ic_id, report_id),
                                lparam: 0,
                            });
                        }
                    }
                }
                self.devices[idx].focus = target.clone();
            }
            self.devices[idx].promotion_type = promotion_type;
        }
        if device_id == 0 {
            self.default_focus = target;
            self.default_promotion_type = promotion_type;
        }
    }
}

static DIAL_STATE: LazyLock<Mutex<DialManager>> = LazyLock::new(|| Mutex::new(DialManager::new()));

#[inline]
fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

#[inline]
fn make_wparam(device_id: u16, report_id: u16) -> WPARAM {
    ((report_id as usize) << 16) | (device_id as usize)
}

#[inline]
fn wr_u32_le(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

#[inline]
unsafe fn read_guest_exact(ptr: *const u8, dst: &mut [u8]) -> bool {
    let addr = ptr as usize;
    addr > u16::MAX as usize
        && addr.checked_add(dst.len()).is_some()
        && memory::guest_io_accessible(addr, dst.len(), false)
        && memory::read_guest_io_bytes(ptr, dst).is_ok()
}

#[inline]
unsafe fn write_guest_exact(ptr: *mut u8, src: &[u8]) -> bool {
    let addr = ptr as usize;
    addr > u16::MAX as usize
        && addr.checked_add(src.len()).is_some()
        && memory::guest_io_accessible(addr, src.len(), true)
        && memory::write_guest_io_bytes(ptr, src).is_ok()
}

/// Validates a non-null `HWND` outside `DIAL_STATE`.
fn validate_live_window(hwnd: HWND) -> Result<Option<WindowRef>, u32> {
    if hwnd.is_null() {
        return Ok(None);
    }
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.data().destroying {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    Ok(Some(WindowRef {
        hwnd: h,
        weak: Arc::downgrade(&w),
    }))
}

/// Delivers queued `WM_INTERACTIVECONTROL_*` messages strictly outside
/// `DIAL_STATE`, revalidating `Weak<Window>` identity before every post.
fn flush_pending_posts(posts: Vec<PendingPost>) {
    for post in posts {
        let Some(w) = post.target.weak.upgrade() else {
            continue;
        };
        if w.hwnd != post.target.hwnd || w.data().destroying {
            continue;
        }
        let same_slot = window::get(post.target.hwnd).is_some_and(|cur| Arc::ptr_eq(&cur, &w));
        drop(w);
        if !same_slot {
            continue;
        }
        let _ = message::post_message(post.target.hwnd, post.msg, post.wparam, post.lparam);
    }
}

/// Retail `win32kfull!MapUsageToCapType` (`0x2e3b84`).
fn map_usage_to_cap_type(page: u16, usage: u16) -> u8 {
    match page {
        HID_PAGE_GENERIC_DESKTOP => match usage {
            0x30..=0x35 => 1, // Position / Axis (X, Y, Z, Rx, Ry, Rz)
            0x36 => 2,        // Slider
            HID_USAGE_DIAL => 3,
            0x38 => 4, // Wheel
            0x39 => 6, // Hat switch
            _ => 0,
        },
        HID_PAGE_BUTTON => 5, // Button (required >= 1)
        HID_PAGE_DIGITIZER => match usage {
            HID_USAGE_TOUCH => 7,
            HID_USAGE_WIDTH | HID_USAGE_HEIGHT => 8,
            _ => 0,
        },
        _ => 0,
    }
}

/// Retail `ClassifyUsageCap` (`0x2e3688..0x2e369f`) value-cap range validity check.
fn is_valid_value_cap(u: &UsageProperties) -> bool {
    !(u.physical_minimum == u.physical_maximum
        && u.logical_minimum == u.logical_maximum
        && u.physical_minimum == 0)
}

/// HID linear logical-to-physical scaling matching `HidP_GetScaledUsageValue`.
fn hid_scaled_value(prop: &UsageProperties, logical: i32) -> i32 {
    if prop.physical_minimum == 0 && prop.physical_maximum == 0 {
        return logical;
    }
    // Both spans may cover the full signed 32-bit domain.
    let l_min = i128::from(prop.logical_minimum);
    let l_max = i128::from(prop.logical_maximum);
    let p_min = i128::from(prop.physical_minimum);
    let p_max = i128::from(prop.physical_maximum);
    if l_max <= l_min || p_max < p_min {
        return logical;
    }
    let num = (i128::from(logical) - l_min) * (p_max - p_min);
    let den = l_max - l_min;
    (p_min + num / den).clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32
}

/// Retail `win32kfull!ComputeUnitScale` (`0x2e3acc`) + `ScaleValue` (`0x2e3c2c`).
fn compute_unit_scale(prop: &UsageProperties, cap_type: u8) -> (i64, i64) {
    let mut num: i64 = 1;
    let mut den: i64 = 1;
    match prop.unit {
        0x11 => num = num.saturating_mul(1000), // SI Linear (cm -> 0.01 mm)
        0x13 => num = num.saturating_mul(2540), // English Linear (inch -> 0.01 mm)
        0x12 => num = num.saturating_mul(5730), // SI Rotation (rad -> 0.01 deg)
        0x14 => num = num.saturating_mul(100),  // English Rotation (deg -> 0.01 deg)
        0 if cap_type == 3 => num = num.saturating_mul(36000), // Retail `0x2e3b43`
        _ => {}
    }
    let raw_exp = (prop.exponent & 0x0F) as i32;
    let exp = if raw_exp >= 8 { raw_exp - 16 } else { raw_exp };
    if exp < 0 {
        for _ in 0..(-exp).min(6) {
            den = den.saturating_mul(10);
        }
    } else if exp > 0 {
        for _ in 0..exp.min(6) {
            num = num.saturating_mul(10);
        }
    }
    (num, den.max(1))
}

fn scale_hid_unit_value(prop: &UsageProperties, cap_type: u8, physical: i32) -> i32 {
    let (num, den) = compute_unit_scale(prop, cap_type);
    i64::from(physical)
        .saturating_mul(num)
        .checked_div(den)
        .unwrap_or(1)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Inspects `usages` against retail Interactive Control requirements
/// (`win32kfull` `0x2e3438`, `0x2e3523`, `0x2e3578`, `0x2e3644`):
/// requires >= 1 valid Dial (`0x01/0x37`) and >= 1 Button (`0x09/*`).
fn parse_device_caps(usages: &[UsageProperties]) -> Option<(u32, u32, DeviceBounds)> {
    let mut dial_count = 0u32;
    let mut button_count = 0u32;
    let mut dim_count = 0u32;
    let mut width_cap: Option<UsageProperties> = None;
    let mut height_cap: Option<UsageProperties> = None;

    for u in usages.iter().take(MAX_DEVICE_USAGES) {
        let cap_type = map_usage_to_cap_type(u.page, u.usage);
        if cap_type == 0 {
            continue;
        }
        if cap_type != 5 && !is_valid_value_cap(u) {
            continue;
        }
        match cap_type {
            3 => dial_count = dial_count.saturating_add(1),
            5 => button_count = button_count.saturating_add(1),
            8 => {
                dim_count = dim_count.saturating_add(1);
                if u.usage == HID_USAGE_WIDTH {
                    width_cap = Some(*u);
                } else if u.usage == HID_USAGE_HEIGHT {
                    height_cap = Some(*u);
                }
            }
            _ => {}
        }
    }

    if dial_count < 1 || button_count < 1 {
        return None;
    }

    let mut bounds = DeviceBounds::default();
    if dim_count == 1 {
        if let Some(cap) = width_cap.or(height_cap) {
            let phys = hid_scaled_value(&cap, cap.logical_maximum);
            let scaled = scale_hid_unit_value(&cap, 8, phys);
            if scaled > 0 {
                bounds.right = scaled;
                bounds.bottom = scaled;
            }
        }
    } else if dim_count >= 2 {
        if let Some(cap) = width_cap {
            let phys = hid_scaled_value(&cap, cap.logical_maximum);
            let scaled = scale_hid_unit_value(&cap, 8, phys);
            if scaled > 0 {
                bounds.right = scaled;
            }
        }
        if let Some(cap) = height_cap {
            let phys = hid_scaled_value(&cap, cap.logical_maximum);
            let scaled = scale_hid_unit_value(&cap, 8, phys);
            if scaled > 0 {
                bounds.bottom = scaled;
            }
        }
    }

    Some((button_count, dial_count, bounds))
}

/// Parses an injected HID report into `ControlState` matching
/// `win32kfull!ParseInputReport` (`0x261330`).
fn parse_report_state(dev: &mut DialDevice, values: &[InputInjectionValue]) -> ControlState {
    let usages = &dev.usages;
    let mut state = ControlState::default();
    for v in values.iter().take(MAX_REPORT_VALUES) {
        let Some(prop) = usages
            .iter()
            .find(|u| u.page == v.page && u.usage == v.usage)
        else {
            continue;
        };
        let cap_type = map_usage_to_cap_type(v.page, v.usage);
        match cap_type {
            1 => {
                // Generic Desktop X/Y (`0x01/0x30`, `0x01/0x31`).
                if v.page == HID_PAGE_GENERIC_DESKTOP {
                    if v.usage == HID_USAGE_X {
                        state.x = v.value;
                        state.raw_x = v.value;
                        state.flags |= STATE_ON_SCREEN;
                    } else if v.usage == HID_USAGE_Y {
                        state.y = v.value;
                        state.raw_y = v.value;
                        state.flags |= STATE_ON_SCREEN;
                    }
                }
            }
            3 => {
                // Dial (`0x01/0x37`): HID scaled -> unit scaled rotation delta.
                if v.value != 0 {
                    let phys = hid_scaled_value(prop, v.value);
                    let unit_one = scale_hid_unit_value(prop, 3, 1);
                    let delta = rotation324::quantize_dial_delta(
                        &mut dev.rotation_acc,
                        scale_hid_unit_value(prop, 3, phys),
                        dev.rotation_resolution,
                        unit_one,
                    );
                    state.rotation_delta = state.rotation_delta.saturating_add(delta);
                }
            }
            5 => {
                // Button (`0x09/1..=5`, retail `0x2e3725..0x2e3759`).
                if v.value != 0 {
                    let bit = match v.usage {
                        1 => STATE_BUTTON_1,
                        2 => STATE_BUTTON_2,
                        3 => STATE_BUTTON_3,
                        4 => STATE_BUTTON_4,
                        5 => STATE_BUTTON_5,
                        _ => 0,
                    };
                    state.flags |= bit;
                }
            }
            7 => {
                // Digitizer Touch (`0x0D/0x33`).
                if v.value != 0 {
                    state.flags |= STATE_TOUCH;
                }
            }
            _ => {}
        }
    }
    state
}

/// Computes the message change mask between `prev` and `next` matching
/// `win32kfull!Device_DetectChange` (`0x15e074`).
fn detect_change_mask(prev: Option<&ControlState>, next: &mut ControlState) -> u32 {
    let mut mask = 0u32;
    if let Some(p) = prev {
        let p_b1 = (p.flags & STATE_BUTTON_1) != 0;
        let n_b1 = (next.flags & STATE_BUTTON_1) != 0;
        if p_b1 != n_b1 {
            mask |= if n_b1 { BIT_BTN1_DOWN } else { BIT_BTN1_UP };
        }

        let p_b2 = (p.flags & STATE_BUTTON_2) != 0;
        let n_b2 = (next.flags & STATE_BUTTON_2) != 0;
        if p_b2 != n_b2 {
            mask |= if n_b2 { BIT_BTN2_DOWN } else { BIT_BTN2_UP };
        }

        let p_t = (p.flags & STATE_TOUCH) != 0;
        let n_t = (next.flags & STATE_TOUCH) != 0;
        if p_t != n_t {
            mask |= if n_t { BIT_TOUCH_DOWN } else { BIT_TOUCH_UP };
        }

        let p_on = (p.flags & STATE_ON_SCREEN) != 0;
        let n_on = (next.flags & STATE_ON_SCREEN) != 0;
        if p.x != next.x || p.y != next.y || p_on != n_on {
            if p_on != n_on {
                if n_on {
                    mask |= BIT_CONTACT_ENTER;
                } else {
                    mask |= BIT_CONTACT_EXIT;
                    // Retail `0x15e1a7..0x15e1b7`: preserve last contact position on exit.
                    next.x = p.x;
                    next.y = p.y;
                    next.raw_x = p.raw_x;
                    next.raw_y = p.raw_y;
                }
            } else if n_on {
                mask |= BIT_CONTACT_MOVE;
            }
        }
    } else {
        if (next.flags & STATE_BUTTON_1) != 0 {
            mask |= BIT_BTN1_DOWN;
        }
        if (next.flags & STATE_BUTTON_2) != 0 {
            mask |= BIT_BTN2_DOWN;
        }
        if (next.flags & STATE_TOUCH) != 0 {
            mask |= BIT_TOUCH_DOWN;
        }
        if (next.flags & STATE_ON_SCREEN) != 0 {
            mask |= BIT_CONTACT_ENTER;
        }
    }

    if next.rotation_delta != 0 {
        mask |= BIT_ROTATION;
    }
    mask
}

/// Encodes `lParam` for a `WM_INTERACTIVECONTROL_*` message (`0x02E8..=0x02F8`)
/// matching `win32kfull!Input_PostMessages` (`0x2e0e84..0x2e0ef5`).
fn message_lparam(msg: u32, state: &ControlState) -> LPARAM {
    match msg {
        0x02ED | 0x02EE | 0x02F0 | 0x02F1 | 0x02F5 => 1,
        0x02EF => state.rotation_delta as isize,
        0x02F2..=0x02F4 => {
            let x = (state.x as u16) as u32;
            let y = (state.y as u16) as u32;
            (((y << 16) | x) as u32) as isize
        }
        _ => 0,
    }
}

fn encode_device_info(dev: &DialDevice) -> [u8; DEVICE_INFO_SIZE] {
    let mut out = [0u8; DEVICE_INFO_SIZE];
    wr_u32_le(&mut out, 0x00, dev.ic_id as u32);
    wr_u32_le(&mut out, 0x04, dev.bounds.left as u32);
    wr_u32_le(&mut out, 0x08, dev.bounds.top as u32);
    wr_u32_le(&mut out, 0x0C, dev.bounds.right as u32);
    wr_u32_le(&mut out, 0x10, dev.bounds.bottom as u32);
    wr_u32_le(&mut out, 0x14, dev.button_count);
    wr_u32_le(&mut out, 0x18, dev.dial_count);
    wr_u32_le(&mut out, 0x1C, 0);
    // Retail `0x2dce71..0x2dcea4`: status = 1 and waveform_count = 0 when no
    // haptics controller is attached.
    wr_u32_le(&mut out, 0x20, 1);
    wr_u32_le(&mut out, 0x24, 0);
    out
}

fn encode_control_info(state: ControlState) -> [u8; CONTROL_INFO_SIZE] {
    let mut out = [0u8; CONTROL_INFO_SIZE];
    wr_u32_le(&mut out, 0x00, 0);
    wr_u32_le(&mut out, 0x04, state.x as u32);
    wr_u32_le(&mut out, 0x08, state.y as u32);
    wr_u32_le(&mut out, 0x0C, state.raw_x as u32);
    wr_u32_le(&mut out, 0x10, state.raw_y as u32);
    wr_u32_le(&mut out, 0x14, state.flags);
    wr_u32_le(&mut out, 0x18, state.rotation_delta as u32);
    out
}

// ===========================================================================
// Public win32u / user32 exports
// ===========================================================================

/// USER32 26100.712 #2609 (0x738d0) jumps directly here. Win32kfull
/// 26100.863 0x29faf0 probes a signed byte count and optional output
/// before looking up LOWORD(id). The manager (0x2dcf68) distinguishes
/// disconnected devices from live input-only devices: without a haptics
/// controller, 0x2e02c0/0x2e02dc return a null list and zero records.
pub unsafe extern "win64" fn NtUserGetInteractiveCtrlSupportedWaveforms(
    id: u32,
    waves: *mut u8,
    bytes: *mut i32,
) -> BOOL {
    if bytes.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut raw = [0; 4];
    if bytes as usize & 3 != 0 || !read_guest_exact(bytes.cast(), &mut raw) {
        return fail(err::ERROR_NOACCESS);
    }
    let capacity = i32::from_le_bytes(raw);
    if !waves.is_null() && capacity > 0
        && (waves as usize & 3 != 0
            || !memory::guest_io_accessible(waves as usize, capacity as usize, true))
    {
        return fail(err::ERROR_NOACCESS);
    }
    let _device = {
        let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        mgr.prune_dead();
        let Some(live) = mgr.devices.iter()
            .find(|d| d.ic_id == id as u16)
            .and_then(|d| d.live.upgrade())
        else {
            return FALSE;
        };
        live
    };
    if !write_guest_exact(bytes.cast(), &0i32.to_le_bytes()) {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

/// Retrieves metadata for a live guest Interactive Control device
/// (`win32kfull.sys` `0x29f8c0` -> `0x2dcda8`; `user32!#2590` direct alias).
pub unsafe extern "win64" fn NtUserGetInteractiveControlDeviceInfo(
    device_id: u32,
    device_info: *mut u8,
) -> BOOL {
    if device_info.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let addr = device_info as usize;
    if (addr & 3) != 0
        || addr <= u16::MAX as usize
        || addr.checked_add(DEVICE_INFO_SIZE).is_none()
        || !memory::guest_io_accessible(addr, DEVICE_INFO_SIZE, true)
    {
        return fail(err::ERROR_NOACCESS);
    }

    let encoded = {
        let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        mgr.prune_dead();
        mgr.devices
            .iter()
            .find(|d| d.ic_id as u32 == device_id)
            .map(encode_device_info)
    };
    let Some(bytes) = encoded else {
        // Retail `0x29f95c`: preserves caller LastError on missing device.
        return FALSE;
    };
    if !write_guest_exact(device_info, &bytes) {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

/// Retrieves state for a live Interactive Control input report identified by
/// `id = (report_id << 16) | device_id` (`win32kfull.sys` `0x29f9d0` ->
/// `0x2dd364`; `user32!#2589` direct alias).
pub unsafe extern "win64" fn NtUserGetInteractiveControlInfo(id: u32, info: *mut u8) -> BOOL {
    if id == 0 || info.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let addr = info as usize;
    if (addr & 3) != 0
        || addr <= u16::MAX as usize
        || addr.checked_add(CONTROL_INFO_SIZE).is_none()
        || !memory::guest_io_accessible(addr, CONTROL_INFO_SIZE, true)
    {
        return fail(err::ERROR_NOACCESS);
    }

    let device_id = (id & 0xFFFF) as u16;
    let report_id = ((id >> 16) & 0xFFFF) as u16;
    let found = {
        let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        mgr.prune_dead();
        mgr.devices
            .iter()
            .find(|d| d.ic_id == device_id)
            .and_then(|d| {
                d.inputs
                    .iter()
                    .rev()
                    .find(|r| r.report_id == report_id)
                    .map(|r| (r.state, r.target.clone()))
            })
    };
    let Some((mut state, target)) = found else {
        // Retail `0x29fa70`: preserves caller LastError on missing device/report.
        return FALSE;
    };

    if let Some(target) = target.filter(|t| {
        window::get(t.hwnd)
            .is_some_and(|w| Arc::as_ptr(&w) == t.weak.as_ptr() && !w.data().destroying)
    }) {
        let saved_err = teb::last_error();
        let mut pt = POINT {
            x: state.x,
            y: state.y,
        };
        if window::physical_to_logical_dpi_point_for_window(target.hwnd as HWND, &mut pt) != FALSE {
            state.x = pt.x;
            state.y = pt.y;
        }
        teb::set_last_error(saved_err);
    }

    let bytes = encode_control_info(state);
    if !write_guest_exact(info, &bytes) {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

/// Queries a scaled HID usage value from a live Interactive Control input
/// report (`win32kfull.sys` `0x2a2040` -> `0x2dd180` -> `0x2e3818`;
/// `user32!#2593` direct alias).
pub unsafe extern "win64" fn NtUserInteractiveControlQueryUsage(
    id: u32,
    link_collection_id: u16,
    usage_page: u16,
    usage: u16,
    value: *mut i32,
) -> BOOL {
    let mut probe = [0u8; 4];
    if !read_guest_exact(value.cast::<u8>(), &mut probe)
        || !write_guest_exact(value.cast::<u8>(), &probe)
    {
        return fail(err::ERROR_NOACCESS);
    }
    let device_id = (id & 0xFFFF) as u16;
    let report_id = ((id >> 16) & 0xFFFF) as u16;
    if device_id == 0 || report_id == 0 || usage_page == 0 || usage == 0 {
        return FALSE;
    }

    let resolved = {
        let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        mgr.prune_dead();
        mgr.devices
            .iter()
            .find(|d| d.ic_id == device_id)
            .and_then(|d| {
                let rec = d.inputs.iter().rev().find(|r| r.report_id == report_id)?;
                if !rec.has_raw_report {
                    return None;
                }
                let prop = d.usages.iter().find(|u| {
                    u.page == usage_page
                        && u.usage == usage
                        && (link_collection_id == 0 || u.level == link_collection_id)
                })?;
                let logical = if let Some(v) = rec
                    .raw_values
                    .iter()
                    .rev()
                    .find(|v| v.page == usage_page && v.usage == usage)
                {
                    v.value
                } else if prop.logical_minimum <= 0 && 0 <= prop.logical_maximum {
                    0
                } else {
                    return None;
                };
                Some(hid_scaled_value(prop, logical))
            })
    };

    let Some(scaled) = resolved else {
        // Retail `0x2a20cc`: preserves caller LastError on lookup failure.
        return FALSE;
    };
    if !write_guest_exact(value.cast::<u8>(), &scaled.to_le_bytes()) {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

/// Sets the Interactive Control focus window and promotion mode for a specific
/// device (`LOWORD(device_id) != 0`) or all devices + defaults (`0`)
/// (`win32kfull.sys` `0x15eb70` -> `0x15ec70`; `user32!#2592` direct alias).
pub unsafe extern "win64" fn NtUserSetInteractiveControlFocus(
    device_id: u32,
    promotion_type: u32,
    hwnd: HWND,
) -> BOOL {
    let target = match validate_live_window(hwnd) {
        Ok(t) => t,
        Err(code) => return fail(code),
    };

    let mut posts = Vec::new();
    {
        let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        mgr.prune_dead();
        mgr.set_focus_locked(
            (device_id & 0xFFFF) as u16,
            promotion_type,
            target,
            &mut posts,
        );
    }
    flush_pending_posts(posts);
    TRUE
}

/// Acquires or clears Interactive Control background-access routing for
/// `message == 0` (all `0x02E8..=0x02F9`) or a single message in
/// `0x02E8..=0x02F9` (`win32kfull.sys` `0x2633d0` -> `0x2628fc`;
/// `user32!#2588` direct alias).
pub unsafe extern "win64" fn NtUserAcquireInteractiveControlBackgroundAccess(
    device_id: u32,
    message: u32,
    hwnd: HWND,
) -> BOOL {
    // Retail `0x263406..0x26344b`: ValidateHwnd runs BEFORE message range check.
    let target = match validate_live_window(hwnd) {
        Ok(t) => t,
        Err(code) => return fail(code),
    };
    let mask = if message == 0 {
        WM_IC_ALL_MASK
    } else if (WM_IC_BASE..=WM_IC_LAST).contains(&message) {
        1u32 << (message - WM_IC_BASE)
    } else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };

    let new_hwnd = target.as_ref().map_or(0, |w| w.hwnd);
    let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    mgr.prune_dead();
    for dev in &mut mgr.devices {
        if device_id != 0 && dev.ic_id as u32 != device_id {
            continue;
        }
        if new_hwnd == 0 {
            dev.bg = None;
            dev.bg_mask = 0;
        } else if dev.bg_hwnd() == new_hwnd {
            dev.bg_mask |= mask;
        } else {
            dev.bg = target.clone();
            dev.bg_mask = mask;
        }
    }
    if device_id == 0 {
        if new_hwnd == 0 {
            mgr.default_bg = None;
            mgr.default_bg_mask = 0;
        } else if mgr.default_bg.as_ref().map_or(0, |w| w.hwnd) == new_hwnd {
            mgr.default_bg_mask |= mask;
        } else {
            mgr.default_bg = target;
            mgr.default_bg_mask = mask;
        }
    }
    TRUE
}

// ===========================================================================
// Genuine guest device lifecycle, report routing, and window retirement hooks
// ===========================================================================

/// Attaches a newly initialized guest synthetic HID device when its TLC is
/// `(0x01, 0x0E)` (`RIMIsInteractiveCtrl`) and its usages include at least one
/// valid Dial (`0x01/0x37`) and one Button (`0x09/*`).
pub(crate) fn on_input_device_added(
    ext_handle: usize,
    page: u16,
    ca_usage: u16,
    usages: &[UsageProperties],
    live: Weak<()>,
) {
    if page != HID_PAGE_GENERIC_DESKTOP
        || ca_usage != HID_USAGE_INTERACTIVE_CONTROL
        || ext_handle == 0
        || live.upgrade().is_none()
    {
        return;
    }
    let Some((button_count, dial_count, bounds)) = parse_device_caps(usages) else {
        return;
    };
    let stored_usages: Vec<UsageProperties> =
        usages.iter().take(MAX_DEVICE_USAGES).copied().collect();

    let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    mgr.prune_dead();
    if mgr.devices.len() >= MAX_INTERACTIVE_CONTROL_DEVICES
        || mgr.devices.iter().any(|d| d.ext_handle == ext_handle)
    {
        return;
    }
    let Some(ic_id) = mgr.alloc_device_id() else {
        return;
    };
    let focus = mgr.default_focus.clone();
    let promotion_type = mgr.default_promotion_type;
    let bg = mgr.default_bg.clone();
    let bg_mask = if bg.is_some() { mgr.default_bg_mask } else { 0 };
    let rotation_resolution = mgr.default_rotation_resolution;
    mgr.devices.push(DialDevice {
        ext_handle,
        live,
        ic_id,
        bounds,
        button_count,
        dial_count,
        rotation_resolution,
        rotation_acc: 0,
        usages: stored_usages,
        focus,
        promotion_type,
        bg,
        bg_mask,
        inputs: VecDeque::new(),
    });
}

/// Removes an Interactive Control device when its synthetic HID handle is
/// destroyed (`NtUserRemoveInjectionDevice` / `DestroySyntheticPointerDevice`).
pub(crate) fn on_input_device_removed(ext_handle: usize) {
    if ext_handle == 0 {
        return;
    }
    let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    mgr.devices
        .retain(|d| d.ext_handle != ext_handle && d.is_live());
}

/// Clears Interactive Control focus and background-access references when a
/// guest window is destroyed (`user32::window::free_window`).
pub(crate) fn on_window_destroyed(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if mgr.default_focus.as_ref().is_some_and(|w| w.hwnd == hwnd) {
        mgr.default_focus = None;
    }
    if mgr.default_bg.as_ref().is_some_and(|w| w.hwnd == hwnd) {
        mgr.default_bg = None;
        mgr.default_bg_mask = 0;
    }
    for dev in &mut mgr.devices {
        if dev.focus_hwnd() == hwnd {
            dev.focus = None;
        }
        if dev.bg_hwnd() == hwnd {
            dev.bg = None;
            dev.bg_mask = 0;
        }
    }
}

/// Processes a genuine guest Interactive Control HID report injected through
/// `NtUserInjectDeviceInput` (`win32kfull!OnInputReport` `0x25c97c` ->
/// `0x25ca28`). Never holds `DIAL_STATE` while posting messages or injecting
/// promoted wheel input.
pub(crate) unsafe fn on_input_device_report(
    ext_handle: usize,
    live: &Weak<()>,
    page: u16,
    ca_usage: u16,
    values: &[InputInjectionValue],
) {
    if page != HID_PAGE_GENERIC_DESKTOP
        || ca_usage != HID_USAGE_INTERACTIVE_CONTROL
        || ext_handle == 0
        || live.upgrade().is_none()
        || values.is_empty()
    {
        return;
    }

    let mut posts = Vec::new();
    let mut promoted_rotation = None;

    {
        let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        mgr.prune_dead();
        let Some(dev_idx) = mgr
            .devices
            .iter()
            .position(|d| d.ext_handle == ext_handle && Weak::ptr_eq(&d.live, live))
        else {
            return;
        };

        let mut next_state = parse_report_state(&mut mgr.devices[dev_idx], values);
        let prev_state = mgr.devices[dev_idx].latest_input().map(|r| r.state);
        let change_mask = detect_change_mask(prev_state.as_ref(), &mut next_state);
        if change_mask == 0 {
            return;
        }

        // Retail `Device_ResolveTarget` (`0x2e0cb0..0x2e0d36`):
        // If a live background-access window matches `change_mask`, promote it
        // to focus with `promotion_type = 0` before queuing/delivering the report.
        let bg_match = mgr.devices[dev_idx]
            .bg
            .as_ref()
            .filter(|w| w.is_likely_live())
            .filter(|_| (mgr.devices[dev_idx].bg_mask & change_mask) != 0)
            .cloned();
        if let Some(bg_ref) = bg_match {
            if mgr.devices[dev_idx].focus_hwnd() != bg_ref.hwnd
                || mgr.devices[dev_idx].promotion_type != 0
            {
                mgr.set_focus_locked(0, 0, Some(bg_ref), &mut posts);
            }
        }

        let Some(dev_idx) = mgr
            .devices
            .iter()
            .position(|d| d.ext_handle == ext_handle && Weak::ptr_eq(&d.live, live))
        else {
            return;
        };
        let ic_id = mgr.devices[dev_idx].ic_id;
        let focus_ref = mgr.devices[dev_idx]
            .focus
            .as_ref()
            .filter(|w| w.is_likely_live())
            .cloned();
        let promotion_type = mgr.devices[dev_idx].promotion_type;

        let report_id = mgr.alloc_report_id();
        let raw_values: Vec<InputInjectionValue> =
            values.iter().take(MAX_REPORT_VALUES).copied().collect();
        mgr.devices[dev_idx].push_input(InputRecord {
            report_id,
            created: Instant::now(),
            target: focus_ref.clone(),
            state: next_state,
            has_raw_report: true,
            raw_values,
        });

        // Retail `Input_GenerateMessage` (`0x2591b3..0x2591ee`):
        // - `promotion_type == 1` (scroll) / `2` (zoom): suppress raw
        //   `WM_INTERACTIVECONTROL_*` app messages; promote rotation into
        //   guest wheel or zoom hotkey input using process interaction flags.
        // - `promotion_type == 0` (or `>= 3`): post matching `0x02E8..=0x02F8`
        //   messages directly to the resolved target window.
        if promotion_type == 1 || promotion_type == 2 {
            if (change_mask & BIT_ROTATION) != 0 && next_state.rotation_delta != 0 {
                promoted_rotation = Some((promotion_type, next_state.rotation_delta));
            }
        } else if let Some(target) = focus_ref {
            let wp = make_wparam(ic_id, report_id);
            for bit in 0..WM_IC_POST_COUNT {
                if (change_mask & (1u32 << bit)) != 0 {
                    let msg = WM_IC_BASE + bit;
                    posts.push(PendingPost {
                        target: target.clone(),
                        msg,
                        wparam: wp,
                        lparam: message_lparam(msg, &next_state),
                    });
                }
            }
        }
    }

    flush_pending_posts(posts);
    if let Some((mode, delta)) = promoted_rotation {
        super::interaction333::dispatch_promoted_dial_rotation(mode, delta);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::input;
    const WHEEL_DELTA: i16 = 120;
    use crate::misc::win32u::{
        NtUserInitializeInputDeviceInjection, NtUserInjectDeviceInput, NtUserRemoveInjectionDevice,
    };
    use crate::strings::to_wide_z;
    use crate::types::HANDLE;
    use crate::user32::{class, cursor, wm, ws, MSG, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    const PAGE_STRIDE: usize = 0x4000; // 16 KiB ARM64 host page
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PM_REMOVE: u32 = 0x0001;
    const MK_CONTROL: usize = 0x0008;

    const HID_USAGE_SLIDER: u16 = 0x36;

    struct DialResetGuard;

    impl DialResetGuard {
        fn new() -> Self {
            Self::reset();
            Self
        }

        fn reset() {
            let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
            *mgr = DialManager::new();
        }
    }

    impl Drop for DialResetGuard {
        fn drop(&mut self) {
            Self::reset();
        }
    }

    struct DeviceGuard(HANDLE);

    impl Drop for DeviceGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = NtUserRemoveInjectionDevice(self.0);
                }
            }
        }
    }

    struct VmGuard(*mut std::ffi::c_void);

    impl Drop for VmGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = memory::VirtualFree(self.0, 0, MEM_RELEASE);
                }
            }
        }
    }

    fn usage_prop(
        level: u16,
        page: u16,
        usage: u16,
        lmin: i32,
        lmax: i32,
        unit: u16,
        exponent: u16,
        pmin: i32,
        pmax: i32,
    ) -> UsageProperties {
        UsageProperties {
            level,
            page,
            usage,
            logical_minimum: lmin,
            logical_maximum: lmax,
            unit,
            exponent,
            count: 1,
            physical_minimum: pmin,
            physical_maximum: pmax,
        }
    }

    fn full_dial_usages() -> Vec<UsageProperties> {
        vec![
            // Dial (0x01/0x37): English Rotation degrees (0x14), exp = -2 (0x0E) -> 1:1 scaling
            usage_prop(
                1,
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_DIAL,
                -3600,
                3600,
                0x14,
                0x0E,
                -3600,
                3600,
            ),
            // Button 1 & Button 2
            usage_prop(1, HID_PAGE_BUTTON, 1, 0, 1, 0, 0, 0, 1),
            usage_prop(1, HID_PAGE_BUTTON, 2, 0, 1, 0, 0, 0, 1),
            // X & Y position
            usage_prop(
                1,
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_X,
                0,
                2000,
                0,
                0,
                0,
                2000,
            ),
            usage_prop(
                1,
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_Y,
                0,
                2000,
                0,
                0,
                0,
                2000,
            ),
            // Digitizer Touch (0x0D/0x33)
            usage_prop(1, HID_PAGE_DIGITIZER, HID_USAGE_TOUCH, 0, 1, 0, 0, 0, 1),
            // Extended custom usage in link collection 2 with physical scaling (0..100 -> 0..1000)
            usage_prop(
                2,
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_SLIDER,
                0,
                100,
                0,
                0,
                0,
                1000,
            ),
        ]
    }

    fn inj_val(page: u16, usage: u16, value: i32) -> InputInjectionValue {
        InputInjectionValue {
            page,
            usage,
            value,
            index: 0,
        }
    }

    unsafe fn make_window(name: &str) -> (HWND, Vec<u16>) {
        let cls = to_wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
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
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            20,
            20,
            240,
            200,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls)
    }

    unsafe fn drain_messages(hwnd: HWND) -> Vec<MSG> {
        let mut out = Vec::new();
        let mut msg = std::mem::zeroed::<MSG>();
        while message::PeekMessageW(&mut msg, hwnd, wm::MOUSEWHEEL, WM_IC_LAST, PM_REMOVE) != FALSE
        {
            assert!(out.len() < 1024);
            out.push(msg);
        }
        out
    }

    unsafe fn create_dial(usages: &[UsageProperties]) -> DeviceGuard {
        let mut h: HANDLE = null_mut();
        assert_eq!(
            NtUserInitializeInputDeviceInjection(
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_INTERACTIVE_CONTROL,
                usages.as_ptr().cast(),
                usages.len() as u32,
                null_mut(),
                3,
                &mut h,
            ),
            TRUE
        );
        assert!(!h.is_null());
        DeviceGuard(h)
    }

    fn rd_u32(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    #[test]
    fn exports_and_verified_user32_ordinals_match_retail_contract() {
        let acq = crate::lookup(
            "win32u.dll",
            "NtUserAcquireInteractiveControlBackgroundAccess",
        )
        .expect("win32u!NtUserAcquireInteractiveControlBackgroundAccess");
        let get_info = crate::lookup("win32u.dll", "NtUserGetInteractiveControlInfo")
            .expect("win32u!NtUserGetInteractiveControlInfo");
        let get_dev = crate::lookup("win32u.dll", "NtUserGetInteractiveControlDeviceInfo")
            .expect("win32u!NtUserGetInteractiveControlDeviceInfo");
        let set_focus = crate::lookup("win32u.dll", "NtUserSetInteractiveControlFocus")
            .expect("win32u!NtUserSetInteractiveControlFocus");
        let query_usage = crate::lookup("win32u.dll", "NtUserInteractiveControlQueryUsage")
            .expect("win32u!NtUserInteractiveControlQueryUsage");

        assert_eq!(crate::lookup_ordinal("user32.dll", 2588), Some(acq));
        assert_eq!(crate::lookup_ordinal("user32.dll", 2589), Some(get_info));
        assert_eq!(crate::lookup_ordinal("user32.dll", 2590), Some(get_dev));
        assert_eq!(crate::lookup_ordinal("user32.dll", 2592), Some(set_focus));
        assert_eq!(crate::lookup_ordinal("user32.dll", 2593), Some(query_usage));
        let waves = crate::lookup("win32u.dll", "NtUserGetInteractiveCtrlSupportedWaveforms").unwrap();
        assert_eq!(crate::lookup_ordinal("user32.dll", 2609), Some(waves));

        // Haptics still resolves to the explicit Wine exception thunks.
        assert!(crate::lookup("win32u.dll", "NtUserSendInteractiveControlHapticsReport").is_some());
        assert!(crate::lookup_ordinal("user32.dll", 2591).is_some());

        for name in [
            "AcquireInteractiveControlBackgroundAccess",
            "GetInteractiveControlInfo",
            "GetInteractiveControlDeviceInfo",
            "SendInteractiveControlHapticsReport",
            "SetInteractiveControlFocus",
            "InteractiveControlQueryUsage",
            "GetInteractiveCtrlSupportedWaveforms",
            "#2609",
            "#2588",
            "#2589",
            "#2590",
            "#2591",
            "#2592",
            "#2593",
        ] {
            assert!(
                crate::lookup("user32.dll", name).is_none(),
                "private ordinal must stay -noname: {name}"
            );
        }
    }

    #[test]
    fn negative_validation_alignment_and_16kib_guard_pages() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = DialResetGuard::new();

        unsafe {
            // 1. NULL / zero-id / invalid HWND / bad message range errors.
            assert_eq!(NtUserGetInteractiveControlDeviceInfo(1, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let mut info_buf = [0xA5u8; CONTROL_INFO_SIZE];
            assert_eq!(
                NtUserGetInteractiveControlInfo(0, info_buf.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtUserGetInteractiveControlInfo(0x0001_0001, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(info_buf.iter().all(|&b| b == 0xA5));

            assert_eq!(
                NtUserInteractiveControlQueryUsage(0x0001_0001, 0, 1, 0x37, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            let bogus_hwnd = 0x1234_5678usize as HWND;
            assert_eq!(NtUserSetInteractiveControlFocus(0, 0, bogus_hwnd), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // Retail ordering: ValidateHwnd runs BEFORE message range validation.
            assert_eq!(
                NtUserAcquireInteractiveControlBackgroundAccess(0, 0x0100, bogus_hwnd),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(
                NtUserAcquireInteractiveControlBackgroundAccess(0, 0x02E7, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtUserAcquireInteractiveControlBackgroundAccess(0, 0x02FA, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 2. Misaligned pointers rejected by GetDeviceInfo & GetInfo, allowed by QueryUsage.
            let mut unaligned = [0x5Au8; DEVICE_INFO_SIZE + 8];
            let p1 = unaligned.as_mut_ptr().add(1);
            assert_eq!(NtUserGetInteractiveControlDeviceInfo(1, p1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(NtUserGetInteractiveControlInfo(0x0001_0001, p1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert!(unaligned.iter().all(|&b| b == 0x5A));

            // 3. 16 KiB (0x4000) RW + NOACCESS / READONLY guard page probes.
            let base = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let _vm = VmGuard(base);
            let p_base = base.cast::<u8>();
            let p_second = p_base.add(PAGE_STRIDE);

            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(p_second.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            // Straddling the 16 KiB boundary into PAGE_NOACCESS (4-byte aligned).
            assert_eq!(
                NtUserGetInteractiveControlDeviceInfo(1, p_second.sub(16)),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                NtUserGetInteractiveControlInfo(0x0001_0001, p_second.sub(12)),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                NtUserInteractiveControlQueryUsage(0x0001_0001, 0, 1, 0x37, p_second.sub(2).cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // PAGE_READONLY output page -> ERROR_NOACCESS on all three getters.
            assert_eq!(
                memory::VirtualProtect(p_second.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(NtUserGetInteractiveControlDeviceInfo(1, p_second), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                NtUserGetInteractiveControlInfo(0x0001_0001, p_second),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                NtUserInteractiveControlQueryUsage(0x0001_0001, 0, 1, 0x37, p_second.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Missing device / report preserves caller LastError.
            let mut dev_buf = [0u8; DEVICE_INFO_SIZE];
            teb::set_last_error(0x3190_0001);
            assert_eq!(
                NtUserGetInteractiveControlDeviceInfo(99, dev_buf.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x3190_0001);
            assert_eq!(
                NtUserGetInteractiveControlInfo(0x0001_0063, info_buf.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x3190_0001);
            let mut qval: i32 = 0x1122_3344;
            assert_eq!(
                NtUserInteractiveControlQueryUsage(0x0001_0063, 0, 1, 0x37, &mut qval),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x3190_0001);
            assert_eq!(qval, 0x1122_3344);
        }
    }

    #[test]
    fn required_caps_capacity_limit_and_weak_handle_lifecycle() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = DialResetGuard::new();

        unsafe {
            // Missing Button cap -> NOT attached as Interactive Control device.
            let dial_only = [usage_prop(
                1,
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_DIAL,
                -100,
                100,
                0x14,
                0x0E,
                -100,
                100,
            )];
            let _g_dial_only = create_dial(&dial_only);

            // Missing Dial cap -> NOT attached as Interactive Control device.
            let btn_only = [usage_prop(1, HID_PAGE_BUTTON, 1, 0, 1, 0, 0, 0, 1)];
            let _g_btn_only = create_dial(&btn_only);

            // Degenerate zero-range Dial cap -> rejected.
            let bad_dial = [
                usage_prop(
                    1,
                    HID_PAGE_GENERIC_DESKTOP,
                    HID_USAGE_DIAL,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ),
                usage_prop(1, HID_PAGE_BUTTON, 1, 0, 1, 0, 0, 0, 1),
            ];
            let _g_bad_dial = create_dial(&bad_dial);

            let mut dev_buf = [0u8; DEVICE_INFO_SIZE];
            assert_eq!(
                NtUserGetInteractiveControlDeviceInfo(1, dev_buf.as_mut_ptr()),
                FALSE
            );

            // Attach 5 valid Interactive Control devices (retail cap = 5); 6th is not attached.
            let valid_usages = full_dial_usages();
            let mut devs = Vec::new();
            for expected_id in 1u32..=5 {
                let g = create_dial(&valid_usages);
                dev_buf.fill(0);
                assert_eq!(
                    NtUserGetInteractiveControlDeviceInfo(expected_id, dev_buf.as_mut_ptr()),
                    TRUE
                );
                assert_eq!(rd_u32(&dev_buf, 0x00), expected_id);
                assert_eq!(rd_u32(&dev_buf, 0x04), 0);
                assert_eq!(rd_u32(&dev_buf, 0x08), 0);
                assert_eq!(rd_u32(&dev_buf, 0x0C), DEFAULT_BOUNDS_HIMETRIC as u32);
                assert_eq!(rd_u32(&dev_buf, 0x10), DEFAULT_BOUNDS_HIMETRIC as u32);
                assert_eq!(rd_u32(&dev_buf, 0x14), 2); // 2 buttons
                assert_eq!(rd_u32(&dev_buf, 0x18), 1); // 1 dial
                assert_eq!(rd_u32(&dev_buf, 0x1C), 0);
                assert_eq!(rd_u32(&dev_buf, 0x20), 1); // no haptics controller
                assert_eq!(rd_u32(&dev_buf, 0x24), 0);
                let mut capacity = 8;
                let mut record = [u32::MAX; 2];
                assert_eq!(NtUserGetInteractiveCtrlSupportedWaveforms(
                    expected_id | 0x10000, record.as_mut_ptr().cast(), &mut capacity,
                ), TRUE);
                assert_eq!(capacity, 0);
                assert_eq!(record, [u32::MAX; 2]);
                devs.push(g);
            }
            let _sixth = create_dial(&valid_usages);
            assert_eq!(
                NtUserGetInteractiveControlDeviceInfo(6, dev_buf.as_mut_ptr()),
                FALSE
            );

            // Removing device 1 frees its live Weak<()> token and slot.
            drop(devs.remove(0));
            let mut capacity = 8;
            assert_eq!(NtUserGetInteractiveCtrlSupportedWaveforms(
                1, std::ptr::null_mut(), &mut capacity,
            ), FALSE);
            assert_eq!(capacity, 8);
            assert_eq!(
                NtUserGetInteractiveControlDeviceInfo(1, dev_buf.as_mut_ptr()),
                FALSE
            );
            let _replacement = create_dial(&valid_usages);
            assert_eq!(
                NtUserGetInteractiveControlDeviceInfo(6, dev_buf.as_mut_ptr()),
                TRUE
            );

            // Pure Weak<()> token expiry without on_input_device_removed still prunes device.
            drop(devs);
            drop(_replacement);
            let live_arc = Arc::new(());
            on_input_device_added(
                0x5b77_0004,
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_INTERACTIVE_CONTROL,
                &valid_usages,
                Arc::downgrade(&live_arc),
            );
            assert_eq!(
                NtUserGetInteractiveControlDeviceInfo(7, dev_buf.as_mut_ptr()),
                TRUE
            );
            drop(live_arc);
            assert_eq!(
                NtUserGetInteractiveControlDeviceInfo(7, dev_buf.as_mut_ptr()),
                FALSE
            );
        }
    }

    #[test]
    fn genuine_reports_query_usage_focus_background_and_promotion_routing() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = DialResetGuard::new();

        unsafe {
            let (hwnd_a, cls_a) = make_window("dial319_win_a");
            let (hwnd_b, cls_b) = make_window("dial319_win_b");
            let _ = drain_messages(hwnd_a);
            let _ = drain_messages(hwnd_b);

            let usages = full_dial_usages();
            let dial = create_dial(&usages);

            // Focus window A in direct app mode (promotion_type = 0).
            teb::set_last_error(0x3190_0009);
            assert_eq!(NtUserSetInteractiveControlFocus(1, 0, hwnd_a), TRUE);
            assert_eq!(teb::last_error(), 0x3190_0009);
            let msgs_a = drain_messages(hwnd_a);
            let got_focus = msgs_a
                .iter()
                .find(|m| m.message == 0x02EB)
                .expect("GOTFOCUS on A");
            assert_eq!(got_focus.wparam & 0xFFFF, 1);
            let focus_id = got_focus.wparam as u32;
            // Focus-only snapshot has no raw report -> QueryUsage returns FALSE.
            let mut qval = -1i32;
            assert_eq!(
                NtUserInteractiveControlQueryUsage(
                    focus_id,
                    0,
                    HID_PAGE_GENERIC_DESKTOP,
                    HID_USAGE_DIAL,
                    &mut qval
                ),
                FALSE
            );

            // Inject genuine report: rotation +150, button 1 down, contact (320, 480), touch 1, slider 42.
            let r1 = [
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 150),
                inj_val(HID_PAGE_BUTTON, 1, 1),
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 320),
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 480),
                inj_val(HID_PAGE_DIGITIZER, HID_USAGE_TOUCH, 1),
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_SLIDER, 42),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r1.as_ptr().cast(), r1.len() as u32),
                TRUE
            );

            let msgs_a = drain_messages(hwnd_a);
            let rot_msg = msgs_a
                .iter()
                .find(|m| m.message == 0x02EF)
                .expect("ROTATION on A");
            assert_eq!(rot_msg.lparam, 150);
            assert!(msgs_a.iter().any(|m| m.message == 0x02F1 && m.lparam == 1));
            assert!(msgs_a.iter().any(|m| m.message == 0x02E8 && m.lparam == 0));
            assert!(msgs_a
                .iter()
                .any(|m| m.message == 0x02F2 && m.lparam == ((480 << 16) | 320)));

            let report_id_full = rot_msg.wparam as u32;
            let mut info = [0u8; CONTROL_INFO_SIZE];
            teb::set_last_error(0x3190_000A);
            assert_eq!(
                NtUserGetInteractiveControlInfo(report_id_full, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3190_000A);
            assert_eq!(rd_u32(&info, 0x00), 0);
            assert_eq!(rd_u32(&info, 0x04), 320);
            assert_eq!(rd_u32(&info, 0x08), 480);
            assert_eq!(rd_u32(&info, 0x0C), 320);
            assert_eq!(rd_u32(&info, 0x10), 480);
            assert_eq!(
                rd_u32(&info, 0x14),
                STATE_TOUCH | STATE_ON_SCREEN | STATE_BUTTON_1
            );
            assert_eq!(rd_u32(&info, 0x18) as i32, 150);

            // QueryUsage with link_collection_id = 0, exact collection 2, wrong collection 1, and unaligned ptr!
            let mut unaligned_q = [0xAAu8; 8];
            let p_q = unaligned_q.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(
                NtUserInteractiveControlQueryUsage(
                    report_id_full,
                    2,
                    HID_PAGE_GENERIC_DESKTOP,
                    HID_USAGE_SLIDER,
                    p_q,
                ),
                TRUE
            );
            assert_eq!(p_q.read_unaligned(), 420); // 42 scaled from 0..100 -> 0..1000
            assert_eq!(unaligned_q[0], 0xAA);
            assert_eq!(unaligned_q[5], 0xAA);
            assert_eq!(
                NtUserInteractiveControlQueryUsage(
                    report_id_full,
                    1, // wrong link collection!
                    HID_PAGE_GENERIC_DESKTOP,
                    HID_USAGE_SLIDER,
                    &mut qval,
                ),
                FALSE
            );

            // Background access on window B ONLY for rotation (0x02EF).
            assert_eq!(
                NtUserAcquireInteractiveControlBackgroundAccess(1, 0x02EF, hwnd_b),
                TRUE
            );

            // Button 1 release (0x02F0) + contact exit (0x02F3) do NOT match 0x02EF -> stay on window A!
            let r2 = [inj_val(HID_PAGE_BUTTON, 1, 0)];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r2.as_ptr().cast(), r2.len() as u32),
                TRUE
            );
            let msgs_a2 = drain_messages(hwnd_a);
            assert!(msgs_a2.iter().any(|m| m.message == 0x02F0));
            assert!(msgs_a2
                .iter()
                .any(|m| m.message == 0x02F3 && m.lparam == ((480 << 16) | 320)));
            assert!(drain_messages(hwnd_b).is_empty());

            // Rotation (0x02EF) matches background mask -> promotes B to focus (A gets LOSTFOCUS, B gets GOTFOCUS + ROTATION)!
            let r3 = [inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, -90)];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r3.as_ptr().cast(), r3.len() as u32),
                TRUE
            );
            assert!(drain_messages(hwnd_a).iter().any(|m| m.message == 0x02EC));
            let msgs_b = drain_messages(hwnd_b);
            assert!(msgs_b.iter().any(|m| m.message == 0x02EB));
            assert!(msgs_b
                .iter()
                .any(|m| m.message == 0x02EF && m.lparam == -90));

            // Promotion mode 1 (scroll): raw 0x02EF suppressed; WM_MOUSEWHEEL (-120 on +rot) synthesized!
            assert_eq!(
                NtUserAcquireInteractiveControlBackgroundAccess(1, 0, null_mut()),
                TRUE
            );
            assert_eq!(NtUserSetInteractiveControlFocus(1, 1, hwnd_b), TRUE);
            let _ = input::SetFocus(hwnd_b);
            let _ = cursor::SetCursorPos(40, 40);
            let _ = drain_messages(hwnd_b);
            let r4_scroll = [inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 30)];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r4_scroll.as_ptr().cast(), r4_scroll.len() as u32),
                TRUE
            );
            let msgs_scroll = drain_messages(hwnd_b);
            assert!(!msgs_scroll.iter().any(|m| m.message == 0x02EF));
            let wheel_s = msgs_scroll
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("promoted scroll wheel");
            assert_eq!(wheel_s.wparam & MK_CONTROL, 0);
            assert_eq!(((wheel_s.wparam >> 16) as u16) as i16, -WHEEL_DELTA);

            // Promotion mode 2 (zoom): raw 0x02EF suppressed; Ctrl+WM_MOUSEWHEEL (+120 on +rot) synthesized!
            assert_eq!(NtUserSetInteractiveControlFocus(1, 2, hwnd_b), TRUE);
            let _ = drain_messages(hwnd_b);
            let r4 = [inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 45)];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r4.as_ptr().cast(), r4.len() as u32),
                TRUE
            );
            let msgs_b = drain_messages(hwnd_b);
            assert!(!msgs_b.iter().any(|m| m.message == 0x02EF));
            let wheel = msgs_b
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("promoted zoom wheel");
            assert_ne!(wheel.wparam & MK_CONTROL, 0);
            assert_eq!(((wheel.wparam >> 16) as u16) as i16, WHEEL_DELTA);

            // Destroying focused window clears focus cleanly without dangling handles.
            assert_eq!(window::DestroyWindow(hwnd_b), TRUE);
            assert_eq!(window::DestroyWindow(hwnd_a), TRUE);
            let _ = class::UnregisterClassW(cls_a.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls_b.as_ptr(), null_mut());
            assert_eq!(NtUserSetInteractiveControlFocus(1, 0, hwnd_b), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
        }
    }
}
