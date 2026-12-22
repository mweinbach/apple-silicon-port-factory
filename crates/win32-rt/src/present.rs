//! API-neutral presentation hooks and per-frame runtime notifications.
//!
//! D3D12 (`d3d12::swapchain`), D3D11 (`d3d11::swapchain`), and Vulkan
//! (`misc::vulkan_1::vkQueuePresentKHR`) all call [`on_present`] once a frame
//! completes presentation so hitch/stall tracking, `PORT_CONTROL_DIR` /
//! `live-probe`, scripted input (`PORT_INPUT_SCRIPT`), and registered
//! [`PresentHook`] callbacks work identically across graphics APIs.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

/// Graphics API that performed a swapchain presentation.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentApi {
    Unknown = 0,
    D3d12 = 1,
    D3d11 = 2,
    Vulkan = 3,
}

impl PresentApi {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::D3d12,
            2 => Self::D3d11,
            3 => Self::Vulkan,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::D3d12 => "d3d12",
            Self::D3d11 => "d3d11",
            Self::Vulkan => "vulkan",
        }
    }
}

/// Callback invoked after every successful swapchain presentation (`(hwnd, frame_number)`).
pub type PresentHook = fn(usize, u32);

static PRESENT_HOOKS: RwLock<Vec<PresentHook>> = RwLock::new(Vec::new());
static HAS_PRESENT_HOOKS: AtomicBool = AtomicBool::new(false);
static INPUT_SCRIPT: OnceLock<Option<String>> = OnceLock::new();
static PRESENT_COUNT: AtomicU32 = AtomicU32::new(0);
static LAST_PRESENT_API: AtomicU8 = AtomicU8::new(0);
static LAST_PRESENT_HWND: AtomicUsize = AtomicUsize::new(0);
static LAST_PRESENT_TS_NS: AtomicU64 = AtomicU64::new(0);
static LAST_PRESENT_DUR_NS: AtomicU64 = AtomicU64::new(0);
static LAST_PRESENT_SYNC: AtomicU32 = AtomicU32::new(0);
static LAST_PRESENT_TID: AtomicU32 = AtomicU32::new(0);
static LAST_PRESENT_CAPTURED: AtomicBool = AtomicBool::new(false);

/// Timing and thread metadata captured on the most recent `Present`:
/// `(timestamp_ns, present_duration_ns, sync_interval, caller_tid)`.
pub fn last_present_meta() -> (u64, u64, u32, u32) {
    (
        LAST_PRESENT_TS_NS.load(Ordering::Acquire),
        LAST_PRESENT_DUR_NS.load(Ordering::Acquire),
        LAST_PRESENT_SYNC.load(Ordering::Acquire),
        LAST_PRESENT_TID.load(Ordering::Acquire),
    )
}

/// True if the most recent `Present` accepted an asynchronous backbuffer capture.
pub fn last_present_captured() -> bool {
    LAST_PRESENT_CAPTURED.load(Ordering::Acquire)
}

/// Process exit hook: drain accepted asynchronous frame captures on clean
/// terminal shutdown so PNG files finish writing before `libc::_exit`.
///
/// Provisional crash reports (`!is_terminal_exit()`) are ignored so resumed
/// execution keeps capturing normally; fatal crash exits (`code >= 0x8000_0000`)
/// skip waiting on a potentially wedged GPU.
pub fn drain_captures_on_exit() {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        if !crate::process::is_terminal_exit() {
            return;
        }
        if crate::process::exit_code().is_some_and(|c| c >= 0x8000_0000) {
            return;
        }
        let _ = d3d12_metal::metal::capture::shutdown_and_drain(
            d3d12_metal::metal::capture::DEFAULT_SHUTDOWN_DRAIN_TIMEOUT,
        );
    }
}

/// Register a per-Present hook (e.g. `live_ctl`, automated test drivers, or telemetry).
pub fn register_present_hook(hook: PresentHook) {
    PRESENT_HOOKS.write().unwrap().push(hook);
    HAS_PRESENT_HOOKS.store(true, Ordering::Release);
}

/// Total number of successful presents recorded across all APIs in this process.
pub fn present_count() -> u32 {
    PRESENT_COUNT.load(Ordering::Acquire)
}

/// Graphics API of the most recent successful present (`PresentApi::Unknown` before frame 1).
pub fn last_present_api() -> PresentApi {
    PresentApi::from_u8(LAST_PRESENT_API.load(Ordering::Acquire))
}

/// Window handle (`HWND`) associated with the most recent successful present.
pub fn last_present_hwnd() -> usize {
    LAST_PRESENT_HWND.load(Ordering::Acquire)
}

/// Notify the runtime that a swapchain frame finished presenting.
///
/// Advances the process-wide monotonic frame counter, updates hitch/stall
/// accounting via [`crate::hitch::on_present`], runs any `PORT_INPUT_SCRIPT`
/// step, and invokes all registered [`PresentHook`] callbacks.
///
/// Returns the 1-based process-wide frame number assigned to this present.
pub fn on_present(api: PresentApi, hwnd: usize, present_ns: u64) -> u32 {
    on_present_with_sync(api, hwnd, present_ns, 0)
}

/// Like [`on_present`], also recording the swapchain `sync_interval` and caller TID for
/// per-frame pacing/breakdown diagnostics.
pub fn on_present_with_sync(api: PresentApi, hwnd: usize, present_ns: u64, sync_interval: u32) -> u32 {
    on_present_with_sync_and_capture(api, hwnd, present_ns, sync_interval, false)
}

/// Like [`on_present_with_sync`], also recording whether this frame accepted a
/// backbuffer capture so timing/hitch/breakdown diagnostics can distinguish
/// captured frames from steady-state frames.
pub fn on_present_with_sync_and_capture(
    api: PresentApi,
    hwnd: usize,
    present_ns: u64,
    sync_interval: u32,
    captured: bool,
) -> u32 {
    let now_ns = crate::hitch::now_ns();
    LAST_PRESENT_TS_NS.store(now_ns, Ordering::Release);
    LAST_PRESENT_DUR_NS.store(present_ns, Ordering::Release);
    LAST_PRESENT_SYNC.store(sync_interval, Ordering::Release);
    LAST_PRESENT_TID.store(crate::teb::current_tid() as u32, Ordering::Release);
    LAST_PRESENT_CAPTURED.store(captured, Ordering::Release);
    let frame = PRESENT_COUNT.fetch_add(1, Ordering::AcqRel) + 1;
    LAST_PRESENT_API.store(api as u8, Ordering::Release);
    LAST_PRESENT_HWND.store(hwnd, Ordering::Release);

    if frame == 1 && cfg!(target_os = "ios") {
        crate::thread::sched::promote_current_thread_interactive();
    }

    crate::hitch::on_present_with_capture(frame, present_ns, captured);
    crate::slstub::on_present();

    let script = INPUT_SCRIPT.get_or_init(|| {
        std::env::var_os("PORT_INPUT_SCRIPT")
            .or_else(|| std::env::var_os("AW2_AUTO_PLAY_SCRIPT"))
            .and_then(|v| v.into_string().ok())
    });
    if let Some(script) = script.as_deref() {
        run_input_script_step(hwnd, frame, script);
    }

    if HAS_PRESENT_HOOKS.load(Ordering::Acquire) {
        let hooks: Vec<PresentHook> = PRESENT_HOOKS
            .read()
            .map(|h| h.clone())
            .unwrap_or_default();
        for hook in hooks {
            hook(hwnd, frame);
        }
    }

    frame
}

/// Default hold duration (in presented frames) for `PORT_INPUT_SCRIPT` entries
/// without an explicit `:hold_frames` third field.
const DEFAULT_SCRIPT_HOLD_FRAMES: u32 = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScriptAction {
    start: u32,
    end: u32,
    name: String,
    /// `(mac_keycode, emits_char)`: when `emits_char` is true, character output is
    /// translated at dispatch time from active keyboard modifier state (`Shift`/`CapsLock`/`Ctrl`).
    mac_key: Option<(u16, bool)>,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumb_lx: i16,
    thumb_ly: i16,
    thumb_rx: i16,
    thumb_ry: i16,
}

impl ScriptAction {
    fn uses_gamepad(&self) -> bool {
        self.buttons != 0
            || self.left_trigger != 0
            || self.right_trigger != 0
            || self.thumb_lx != 0
            || self.thumb_ly != 0
            || self.thumb_rx != 0
            || self.thumb_ry != 0
    }
}

/// Map a keyboard-only `key_<name>` suffix to `(mac_keycode, emits_char)`.
fn parse_script_key(key: &str) -> Option<(u16, bool)> {
    let entry = match key {
        "a" => (0x00, true),
        "s" => (0x01, true),
        "d" => (0x02, true),
        "f" => (0x03, true),
        "h" => (0x04, true),
        "g" => (0x05, true),
        "z" => (0x06, true),
        "x" => (0x07, true),
        "c" => (0x08, true),
        "v" => (0x09, true),
        "b" => (0x0B, true),
        "q" => (0x0C, true),
        "w" => (0x0D, true),
        "e" => (0x0E, true),
        "r" => (0x0F, true),
        "y" => (0x10, true),
        "t" => (0x11, true),
        "1" => (0x12, true),
        "2" => (0x13, true),
        "3" => (0x14, true),
        "4" => (0x15, true),
        "6" => (0x16, true),
        "5" => (0x17, true),
        "9" => (0x19, true),
        "7" => (0x1A, true),
        "8" => (0x1C, true),
        "0" => (0x1D, true),
        "o" => (0x1F, true),
        "u" => (0x20, true),
        "i" => (0x22, true),
        "p" => (0x23, true),
        "enter" | "return" => (0x24, true),
        "l" => (0x25, true),
        "j" => (0x26, true),
        "k" => (0x28, true),
        "n" => (0x2D, true),
        "m" => (0x2E, true),
        "tab" => (0x30, true),
        "space" => (0x31, true),
        "backspace" | "back" => (0x33, true),
        "esc" | "escape" => (0x35, true),
        "shift" | "lshift" => (0x38, false),
        "rshift" => (0x3C, false),
        "alt" | "lalt" => (0x3A, false),
        "ralt" => (0x3D, false),
        "ctrl" | "lctrl" => (0x3B, false),
        "rctrl" => (0x3E, false),
        "f1" => (0x7A, false),
        "f2" => (0x78, false),
        "f3" => (0x63, false),
        "f4" => (0x76, false),
        "f5" => (0x60, false),
        "f6" => (0x61, false),
        "f7" => (0x62, false),
        "f8" => (0x64, false),
        "f9" => (0x65, false),
        "f10" => (0x6D, false),
        "f11" => (0x67, false),
        "f12" => (0x6F, false),
        "insert" | "ins" => (0x72, false),
        "home" => (0x73, false),
        "pageup" | "pgup" => (0x74, false),
        "delete" | "del" => (0x75, false),
        "end" => (0x77, false),
        "pagedown" | "pgdn" => (0x79, false),
        "left" => (0x7B, false),
        "right" => (0x7C, false),
        "down" => (0x7D, false),
        "up" => (0x7E, false),
        _ => return None,
    };
    Some(entry)
}

/// True for macOS modifier keycodes (`Shift`, `Alt`, `Ctrl`) so same-frame
/// scripted combos update modifier state before character keys are translated.
fn is_script_modifier_mac(mac: u16) -> bool {
    matches!(mac, 0x38 | 0x3C | 0x3A | 0x3D | 0x3B | 0x3E)
}

/// Resolve UTF-16 character output for a scripted key press using the live
/// keyboard modifier state (`Shift`, `CapsLock`, `Ctrl`).
fn translate_script_key_chars(mac: u16, emits_char: bool) -> Vec<u16> {
    use crate::user32::{input, keymap};

    if !emits_char || input::async_down(keymap::VK_CONTROL) {
        return Vec::new();
    }
    let Some(key) = keymap::from_mac(mac) else {
        return Vec::new();
    };
    keymap::us_char(key.vk as u32, input::shift_down(), input::caps_on())
        .into_iter()
        .collect()
}

/// Map a gamepad-only `pad_<name>` suffix to XInput state fields
/// `(buttons, lt, rt, lx, ly, rx, ry)`.
fn parse_script_pad(pad: &str) -> Option<(u16, u8, u8, i16, i16, i16, i16)> {
    use crate::misc::xinput1_4::btn;

    let entry = match pad {
        "a" => (btn::A, 0, 0, 0, 0, 0, 0),
        "b" => (btn::B, 0, 0, 0, 0, 0, 0),
        "x" => (btn::X, 0, 0, 0, 0, 0, 0),
        "y" => (btn::Y, 0, 0, 0, 0, 0, 0),
        "start" => (btn::START, 0, 0, 0, 0, 0, 0),
        "back" | "select" | "view" => (btn::BACK, 0, 0, 0, 0, 0, 0),
        "lb" | "l1" => (btn::LEFT_SHOULDER, 0, 0, 0, 0, 0, 0),
        "rb" | "r1" => (btn::RIGHT_SHOULDER, 0, 0, 0, 0, 0, 0),
        "ls" | "l3" => (btn::LEFT_THUMB, 0, 0, 0, 0, 0, 0),
        "rs" | "r3" => (btn::RIGHT_THUMB, 0, 0, 0, 0, 0, 0),
        "lt" | "l2" => (0, 255, 0, 0, 0, 0, 0),
        "rt" | "r2" => (0, 0, 255, 0, 0, 0, 0),
        "up" | "dup" | "dpad_up" => (btn::DPAD_UP, 0, 0, 0, 0, 0, 0),
        "down" | "ddown" | "dpad_down" => (btn::DPAD_DOWN, 0, 0, 0, 0, 0, 0),
        "left" | "dleft" | "dpad_left" => (btn::DPAD_LEFT, 0, 0, 0, 0, 0, 0),
        "right" | "dright" | "dpad_right" => (btn::DPAD_RIGHT, 0, 0, 0, 0, 0, 0),
        "ls_up" => (0, 0, 0, 0, i16::MAX, 0, 0),
        "ls_down" => (0, 0, 0, 0, i16::MIN, 0, 0),
        "ls_left" => (0, 0, 0, i16::MIN, 0, 0, 0),
        "ls_right" => (0, 0, 0, i16::MAX, 0, 0, 0),
        "rs_up" => (0, 0, 0, 0, 0, 0, i16::MAX),
        "rs_down" => (0, 0, 0, 0, 0, 0, i16::MIN),
        "rs_left" => (0, 0, 0, 0, 0, i16::MIN, 0),
        "rs_right" => (0, 0, 0, 0, 0, i16::MAX, 0),
        _ => return None,
    };
    Some(entry)
}

fn parse_input_script(script: &str) -> Vec<ScriptAction> {
    use crate::misc::xinput1_4::btn;

    let mut out = Vec::new();
    for item in script.split(',') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split(':');
        let Some(start_s) = parts.next() else {
            continue;
        };
        let Some(action_s) = parts.next() else {
            continue;
        };
        let hold_s = parts.next();
        if parts.next().is_some() {
            continue;
        }
        let Ok(start) = start_s.trim().parse::<u32>() else {
            continue;
        };
        let hold = match hold_s {
            Some(h) => match h.trim().parse::<u32>() {
                Ok(n) => n.max(1),
                Err(_) => continue,
            },
            None => DEFAULT_SCRIPT_HOLD_FRAMES,
        };
        let name = action_s.trim().to_ascii_lowercase();
        let (mac_key, buttons, left_trigger, right_trigger, thumb_lx, thumb_ly, thumb_rx, thumb_ry) =
            if let Some(key) = name.strip_prefix("key_") {
                let Some(mk) = parse_script_key(key) else {
                    continue;
                };
                (Some(mk), 0, 0, 0, 0, 0, 0, 0)
            } else if let Some(pad) = name.strip_prefix("pad_") {
                let Some((b, lt, rt, lx, ly, rx, ry)) = parse_script_pad(pad) else {
                    continue;
                };
                (None, b, lt, rt, lx, ly, rx, ry)
            } else {
                match name.as_str() {
                    "enter" => (Some((0x24, true)), btn::A, 0, 0, 0, 0, 0, 0),
                    "space" => (Some((0x31, true)), btn::A, 0, 0, 0, 0, 0, 0),
                    "a" => (Some((0x24, true)), btn::A, 0, 0, 0, 0, 0, 0),
                    "esc" | "b" => (Some((0x35, true)), btn::B, 0, 0, 0, 0, 0, 0),
                    "x" => (Some((0x07, true)), btn::X, 0, 0, 0, 0, 0, 0),
                    "y" => (Some((0x10, true)), btn::Y, 0, 0, 0, 0, 0, 0),
                    "start" => (Some((0x24, true)), btn::START, 0, 0, 0, 0, 0, 0),
                    "back" | "select" | "tab" => {
                        (Some((0x30, true)), btn::BACK, 0, 0, 0, 0, 0, 0)
                    }
                    "lb" => (Some((0x0C, true)), btn::LEFT_SHOULDER, 0, 0, 0, 0, 0, 0),
                    "rb" => (Some((0x0E, true)), btn::RIGHT_SHOULDER, 0, 0, 0, 0, 0, 0),
                    "lt" => (None, 0, 255, 0, 0, 0, 0, 0),
                    "rt" => (None, 0, 0, 255, 0, 0, 0, 0),
                    "up" => (Some((0x7E, false)), btn::DPAD_UP, 0, 0, 0, 0, 0, 0),
                    "down" => (Some((0x7D, false)), btn::DPAD_DOWN, 0, 0, 0, 0, 0, 0),
                    "left" => (Some((0x7B, false)), btn::DPAD_LEFT, 0, 0, 0, 0, 0, 0),
                    "right" => (Some((0x7C, false)), btn::DPAD_RIGHT, 0, 0, 0, 0, 0, 0),
                    "ls_up" => (Some((0x0D, false)), 0, 0, 0, 0, i16::MAX, 0, 0),
                    "ls_down" => (Some((0x01, false)), 0, 0, 0, 0, i16::MIN, 0, 0),
                    "ls_left" => (Some((0x00, false)), 0, 0, 0, i16::MIN, 0, 0, 0),
                    "ls_right" => (Some((0x02, false)), 0, 0, 0, i16::MAX, 0, 0, 0),
                    _ => continue,
                }
            };
        out.push(ScriptAction {
            start,
            end: start.saturating_add(hold),
            name,
            mac_key,
            buttons,
            left_trigger,
            right_trigger,
            thumb_lx,
            thumb_ly,
            thumb_rx,
            thumb_ry,
        });
    }
    out
}

fn combined_gamepad_at(actions: &[ScriptAction], frame: u32) -> crate::misc::xinput1_4::Gamepad {
    let mut gp = crate::misc::xinput1_4::Gamepad::default();
    let mut lx: i32 = 0;
    let mut ly: i32 = 0;
    let mut rx: i32 = 0;
    let mut ry: i32 = 0;
    for a in actions {
        if a.start <= frame && frame < a.end {
            gp.buttons |= a.buttons;
            gp.left_trigger = gp.left_trigger.max(a.left_trigger);
            gp.right_trigger = gp.right_trigger.max(a.right_trigger);
            lx += a.thumb_lx as i32;
            ly += a.thumb_ly as i32;
            rx += a.thumb_rx as i32;
            ry += a.thumb_ry as i32;
        }
    }
    gp.thumb_lx = lx.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    gp.thumb_ly = ly.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    gp.thumb_rx = rx.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    gp.thumb_ry = ry.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    gp
}

/// Generic scripted input runner (`PORT_INPUT_SCRIPT="900:key_space:4,1000:pad_ls_up:60"`).
///
/// Supports legacy dual-device actions (`enter`, `space`, `ls_up`, ...) as well as
/// single-device keyboard-only (`key_*`) and XInput-only (`pad_*`) actions so titles
/// that switch prompts or drop confirms on simultaneous keyboard + controller traffic
/// can be driven cleanly.
fn run_input_script_step(hwnd: usize, frame: u32, script: &str) {
    use crate::misc::xinput1_4::{self, DeviceInfo};
    use crate::user32::input::{self, NativeKey};
    input::force_focus_for_autoplay(hwnd);
    let actions = parse_input_script(script);
    let connect_frame = actions
        .iter()
        .filter(|a| a.uses_gamepad())
        .map(|a| a.start)
        .min()
        .map(|first| first.clamp(1, 30));
    if connect_frame == Some(frame) {
        xinput1_4::backend_connect(
            0,
            DeviceInfo {
                name: "Virtual Controller".into(),
                wireless: false,
                rumble: false,
                battery: None,
            },
        );
    }
    let mut gamepad_changed = false;
    // Apply releases first, then modifier presses, then all remaining presses so
    // same-frame modifier+character combos translate consistently regardless of order.
    for a in &actions {
        if frame == a.end {
            if a.uses_gamepad() {
                gamepad_changed = true;
            }
            log::info!(target: "d3d", "input script: frame {frame} {} up", a.name);
            if let Some((mac, _)) = a.mac_key {
                let still_held = actions.iter().any(|other| {
                    other.start <= frame
                        && frame < other.end
                        && other.mac_key.is_some_and(|(m, _)| m == mac)
                });
                if !still_held {
                    input::native_key(NativeKey {
                        mac,
                        down: false,
                        repeat: false,
                        chars: Vec::new(),
                    });
                }
            }
        }
    }
    for pass_modifiers in [true, false] {
        for a in &actions {
            if frame != a.start {
                continue;
            }
            let is_mod = a.mac_key.is_some_and(|(mac, _)| is_script_modifier_mac(mac));
            if is_mod != pass_modifiers {
                continue;
            }
            if a.uses_gamepad() {
                gamepad_changed = true;
            }
            log::info!(
                target: "d3d",
                "input script: frame {frame} {} down (hold={})",
                a.name,
                a.end.saturating_sub(a.start)
            );
            if let Some((mac, emits_char)) = a.mac_key {
                input::native_key(NativeKey {
                    mac,
                    down: true,
                    repeat: false,
                    chars: translate_script_key_chars(mac, emits_char),
                });
            }
        }
    }
    if gamepad_changed {
        xinput1_4::backend_update(0, combined_gamepad_at(&actions, frame));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static HOOK_LOG: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());

    fn record_hook(hwnd: usize, frame: u32) {
        HOOK_LOG.lock().unwrap().push((hwnd, frame));
    }

    #[test]
    fn on_present_dispatches_hooks_and_tracks_api_metadata() {
        HOOK_LOG.lock().unwrap().clear();
        register_present_hook(record_hook);
        let base = present_count();

        let f1 = on_present(PresentApi::D3d11, 0x1111, 500_000);
        assert_eq!(f1, base + 1);
        assert_eq!(last_present_api(), PresentApi::D3d11);
        assert_eq!(last_present_hwnd(), 0x1111);

        let f2 = on_present(PresentApi::Vulkan, 0x2222, 600_000);
        assert_eq!(f2, base + 2);
        assert_eq!(last_present_api(), PresentApi::Vulkan);
        assert_eq!(last_present_hwnd(), 0x2222);

        let f3 = on_present(PresentApi::D3d12, 0x3333, 700_000);
        assert_eq!(f3, base + 3);
        assert_eq!(last_present_api(), PresentApi::D3d12);
        assert_eq!(last_present_hwnd(), 0x3333);

        let entries = HOOK_LOG.lock().unwrap();
        assert!(entries.contains(&(0x1111, f1)));
        assert!(entries.contains(&(0x2222, f2)));
        assert!(entries.contains(&(0x3333, f3)));
    }

    #[test]
    fn on_present_with_sync_records_d3d11_sync_interval_and_duration() {
        let base = present_count();
        let f1 = on_present_with_sync(PresentApi::D3d11, 0x4444, 16_500_000, 1);
        assert_eq!(f1, base + 1);
        assert_eq!(last_present_api(), PresentApi::D3d11);
        assert_eq!(last_present_hwnd(), 0x4444);
        let (ts1, dur1, sync1, _tid1) = last_present_meta();
        assert!(ts1 > 0);
        assert_eq!(dur1, 16_500_000);
        assert_eq!(sync1, 1);

        let f2 = on_present_with_sync(PresentApi::D3d11, 0x4444, 250_000, 0);
        assert_eq!(f2, base + 2);
        let (_ts2, dur2, sync2, _tid2) = last_present_meta();
        assert_eq!(dur2, 250_000);
        assert_eq!(sync2, 0);

        let f3 = on_present_with_sync(PresentApi::D3d11, 0x4444, 33_000_000, 2);
        assert_eq!(f3, base + 3);
        let (_ts3, dur3, sync3, _tid3) = last_present_meta();
        assert_eq!(dur3, 33_000_000);
        assert_eq!(sync3, 2);
        assert!(!last_present_captured());
    }

    #[test]
    fn on_present_with_sync_and_capture_tracks_capture_flag_and_provisional_exit_is_noop() {
        let base = present_count();
        let f1 = on_present_with_sync_and_capture(PresentApi::D3d12, 0x5555, 8_000_000, 0, true);
        assert_eq!(f1, base + 1);
        assert!(last_present_captured());

        let f2 = on_present_with_sync_and_capture(PresentApi::D3d12, 0x5555, 8_100_000, 0, false);
        assert_eq!(f2, base + 2);
        assert!(!last_present_captured());

        // Provisional (non-terminal) exit hook calls must not shut down the global
        // capture manager or reject subsequent capture requests.
        assert!(!crate::process::is_terminal_exit());
        drain_captures_on_exit();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let h = d3d12_metal::metal::capture::request_next("/tmp/port_provisional_noop_unused.png");
            assert!(
                !matches!(h.status(), d3d12_metal::metal::capture::CaptureStatus::Dropped { .. }),
                "provisional drain_captures_on_exit must not shut down global CaptureManager"
            );
            // Pop the test pending request so it does not leak into other tests.
            let req = d3d12_metal::metal::capture::take_request_for_frame(u64::MAX);
            if let Some(r) = req {
                r.fail(None, "test cleanup");
            }
        }
    }

    #[test]
    fn input_script_parses_default_and_custom_hold_and_combines_overlapping_gamepad_state() {
        use crate::misc::xinput1_4::btn;

        let actions = parse_input_script(
            "100:enter, 200:space:60, 210:ls_up:30, 220:rt:15, 300:start:0, bad:entry, 400:unknown:5",
        );
        assert_eq!(actions.len(), 5);
        assert_eq!((actions[0].start, actions[0].end, actions[0].buttons), (100, 106, btn::A));
        assert_eq!((actions[1].start, actions[1].end, actions[1].buttons), (200, 260, btn::A));
        assert_eq!((actions[2].start, actions[2].end, actions[2].thumb_ly), (210, 240, i16::MAX));
        assert_eq!((actions[3].start, actions[3].end, actions[3].right_trigger), (220, 235, 255));
        // Hold duration 0 clamps to 1 frame.
        assert_eq!((actions[4].start, actions[4].end, actions[4].buttons), (300, 301, btn::START));

        // At frame 225, space (btn::A), ls_up (thumb_ly=MAX), and rt (right_trigger=255) are all active.
        let gp225 = combined_gamepad_at(&actions, 225);
        assert_eq!(gp225.buttons, btn::A);
        assert_eq!(gp225.thumb_ly, i16::MAX);
        assert_eq!(gp225.right_trigger, 255);

        // At frame 245, ls_up & rt released, while space:60 remains continuously held until 260.
        let gp245 = combined_gamepad_at(&actions, 245);
        assert_eq!(gp245.buttons, btn::A);
        assert_eq!(gp245.thumb_ly, 0);
        assert_eq!(gp245.right_trigger, 0);

        // At frame 260, everything is released.
        let gp260 = combined_gamepad_at(&actions, 260);
        assert_eq!(gp260, crate::misc::xinput1_4::Gamepad::default());
    }

    #[test]
    fn input_script_parses_single_device_key_and_pad_actions() {
        use crate::misc::xinput1_4::btn;

        let actions = parse_input_script(
            "10:key_space:4, 12:key_w:8, 15:key_shift:3, 18:key_f5:2, 20:key_bogus:5, \
             30:pad_ls_up:20, 30:pad_rt:10, 32:pad_a:5, 34:pad_rs_right:6, 35:pad_l3:4, 40:pad_bogus:5",
        );
        assert_eq!(actions.len(), 9);

        // Keyboard-only actions carry mac_key and zero gamepad state.
        for a in &actions[..4] {
            assert!(a.mac_key.is_some(), "expected mac_key for {}", a.name);
            assert!(!a.uses_gamepad(), "key_* action {} must not touch gamepad", a.name);
        }
        assert_eq!(actions[0].mac_key, Some((0x31, true)));
        assert_eq!(actions[1].mac_key, Some((0x0D, true)));
        assert_eq!(actions[2].mac_key, Some((0x38, false)));
        assert_eq!(actions[3].mac_key, Some((0x60, false)));
        assert_eq!(
            combined_gamepad_at(&actions, 12),
            crate::misc::xinput1_4::Gamepad::default()
        );

        // Gamepad-only actions carry zero mac_key and merge cleanly.
        for a in &actions[4..] {
            assert!(a.mac_key.is_none(), "pad_* action {} must not emit keyboard", a.name);
            assert!(a.uses_gamepad(), "expected gamepad state for {}", a.name);
        }
        let gp35 = combined_gamepad_at(&actions, 35);
        assert_eq!(gp35.buttons, btn::A | btn::LEFT_THUMB);
        assert_eq!(gp35.right_trigger, 255);
        assert_eq!(gp35.thumb_ly, i16::MAX);
        assert_eq!(gp35.thumb_rx, i16::MAX);

        let gp45 = combined_gamepad_at(&actions, 45);
        assert_eq!(gp45.buttons, 0);
        assert_eq!(gp45.right_trigger, 0);
        assert_eq!(gp45.thumb_ly, i16::MAX);
        assert_eq!(gp45.thumb_rx, 0);
    }

    #[test]
    fn input_script_single_device_dispatch_isolates_keyboard_and_xinput() {
        use crate::misc::xinput1_4::{self, btn, Gamepad, State, XInputGetState};
        use crate::user32::input;

        const ERROR_SUCCESS: u32 = 0;
        const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;

        // Start from a clean disconnected controller and released keyboard state.
        xinput1_4::backend_disconnect(0);
        input::release_all_keys();

        // 1. Keyboard-only script must NOT connect a virtual gamepad or update XInput.
        let kb_only = "10:key_space:4";
        for frame in 1..=35 {
            run_input_script_step(0, frame, kb_only);
            if frame == 10 {
                assert!(input::async_down(0x20), "VK_SPACE should be down at frame 10");
            } else if frame == 14 {
                assert!(!input::async_down(0x20), "VK_SPACE should be released at frame 14");
            }
        }
        let mut st = State::default();
        assert_eq!(unsafe { XInputGetState(0, &mut st) }, ERROR_DEVICE_NOT_CONNECTED);

        // 2. Mixed script: key_* transitions must NOT bump XInput packet number, and
        //    pad_* transitions must NOT press keyboard keys.
        let mixed = "40:key_space:4, 50:pad_ls_up:10, 50:pad_rt:5, 52:pad_a:3";
        for frame in 1..=30 {
            run_input_script_step(0, frame, mixed);
        }
        assert_eq!(unsafe { XInputGetState(0, &mut st) }, ERROR_SUCCESS);
        let pkt_after_connect = st.packet;

        for frame in 31..=45 {
            run_input_script_step(0, frame, mixed);
            if frame == 40 {
                assert!(input::async_down(0x20));
            } else if frame == 44 {
                assert!(!input::async_down(0x20));
            }
            assert_eq!(unsafe { XInputGetState(0, &mut st) }, ERROR_SUCCESS);
            assert_eq!(
                st.packet, pkt_after_connect,
                "key_space transition at frame {frame} must not bump XInput packet"
            );
        }

        // Frame 50: pad_ls_up + pad_rt -> XInput updated, keyboard W untouched.
        run_input_script_step(0, 50, mixed);
        assert!(!input::async_down(b'W'), "pad_ls_up must not press keyboard W");
        assert_eq!(unsafe { XInputGetState(0, &mut st) }, ERROR_SUCCESS);
        assert!(st.packet != pkt_after_connect);
        assert_eq!(st.gamepad.thumb_ly, i16::MAX);
        assert_eq!(st.gamepad.right_trigger, 255);
        assert_eq!(st.gamepad.buttons, 0);

        // Frame 52: pad_a added -> btn::A set, keyboard Enter untouched.
        run_input_script_step(0, 52, mixed);
        assert!(!input::async_down(0x0D), "pad_a must not press keyboard Enter");
        assert_eq!(unsafe { XInputGetState(0, &mut st) }, ERROR_SUCCESS);
        assert_eq!(st.gamepad.buttons, btn::A);
        assert_eq!(st.gamepad.thumb_ly, i16::MAX);
        assert_eq!(st.gamepad.right_trigger, 255);

        // Frame 55: pad_rt and pad_a released, pad_ls_up still held.
        run_input_script_step(0, 55, mixed);
        assert_eq!(unsafe { XInputGetState(0, &mut st) }, ERROR_SUCCESS);
        assert_eq!(st.gamepad.buttons, 0);
        assert_eq!(st.gamepad.right_trigger, 0);
        assert_eq!(st.gamepad.thumb_ly, i16::MAX);

        // Frame 60: all pad_* actions released.
        run_input_script_step(0, 60, mixed);
        assert_eq!(unsafe { XInputGetState(0, &mut st) }, ERROR_SUCCESS);
        assert_eq!(st.gamepad, Gamepad::default());

        xinput1_4::backend_disconnect(0);
        input::release_all_keys();
    }

    #[test]
    fn input_script_translates_characters_using_active_modifier_state() {
        use crate::user32::input;

        input::release_all_keys();
        // Unshifted 'a' and '1'
        assert_eq!(translate_script_key_chars(0x00, true), vec![b'a' as u16]);
        assert_eq!(translate_script_key_chars(0x12, true), vec![b'1' as u16]);

        // Hold Shift via scripted key_shift, then verify 'a' -> 'A' and '1' -> '!'.
        let script = "10:key_shift:10, 12:key_a:2, 14:key_1:2, 25:key_ctrl:5";
        run_input_script_step(0, 10, script);
        assert!(input::shift_down());
        assert_eq!(translate_script_key_chars(0x00, true), vec![b'A' as u16]);
        assert_eq!(translate_script_key_chars(0x12, true), vec![b'!' as u16]);
        assert_eq!(translate_script_key_chars(0x38, false), Vec::<u16>::new());

        // Release Shift at frame 20 -> returns to lowercase / unshifted digit.
        run_input_script_step(0, 20, script);
        assert!(!input::shift_down());
        assert_eq!(translate_script_key_chars(0x00, true), vec![b'a' as u16]);
        assert_eq!(translate_script_key_chars(0x12, true), vec![b'1' as u16]);

        // Hold Ctrl at frame 25 -> suppresses printable character emission.
        run_input_script_step(0, 25, script);
        assert_eq!(translate_script_key_chars(0x08, true), Vec::<u16>::new());
        run_input_script_step(0, 30, script);
        assert_eq!(translate_script_key_chars(0x08, true), vec![b'c' as u16]);

        input::release_all_keys();
    }
}
