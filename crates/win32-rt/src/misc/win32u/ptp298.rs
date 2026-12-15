//! Guest-local Win64 `win32u.dll` Precision Touchpad configuration and enable
//! syscalls, matching `user32.dll` private `-noname` ordinal wrappers (`#2544`,
//! `#2548`, `#2549`), `SPI_GETTOUCHPADPARAMETERS` (`0x00AE`) /
//! `SPI_SETTOUCHPADPARAMETERS` (`0x00AF`) support, and the genuine guest
//! Precision Touchpad device and input processor (`win32u::ptp298`).
//!
//! # Implemented exports (7 Wine 12 exports)
//! - `win32u!NtUserSetFeatureReportResponse(device: HANDLE, values: *const u8,
//!   count: u32) -> BOOL` (retail `user32.dll!SetFeatureReportResponse` direct
//!   alias, Win11 ord `2326` RVA `0x756b0` -> `jmp [__imp_NtUserSetFeatureReportResponse]`,
//!   Win10 `10240` ord `2275` RVA `0x34450` syscall `0x1425`):
//!   validates `count` in `1..=7` (`ERROR_INVALID_PARAMETER`), interactive
//!   station (`ERROR_ACCESS_DENIED`), 4-byte alignment and checked bounded read
//!   (`12..=84` bytes, `ERROR_NOACCESS` via SEH `0x2559a3`), restricts updates
//!   to live guest synthetic `(0x0D, 0x05)` Precision Touchpads satisfying
//!   `prop315::has_required_ptp_usages` before their first
//!   `NtUserInjectDeviceInput` report, and atomically applies Digitizer `0x0D`
//!   usage `0x55` (`Contact Count Maximum`, `1..=5`) observable via
//!   `GetPointerDevice(s)`, `SPI_GETTOUCHPADPARAMETERS`,
//!   `NtUserGetPrecisionTouchPadConfiguration`, and contact clamping while
//!   preserving `LastError`. Digitizer usage `0x59` (Pad Type) is intentionally
//!   rejected because retail `win32kbase.sys` only reads `pPointerDeviceInfo+0x3c0`
//!   for internal ETW telemetry (`0x1b20f8`, `0xd1dfc`) with no observable Win32
//!   API or input effect.
//! - `win32u!NtUserEnableTouchPad(enable: BOOL) -> BOOL`
//!   (and `user32!#2544` `-noname` `EnableTouchPad`, direct alias):
//!   normalizes `enable != 0`, persists `Enabled` (`REG_DWORD`) under guest
//!   `HKCU\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad\Status`
//!   (propagating guest registry errors honestly without mutating in-memory
//!   state), updates the guest session `gPTPEnabled` state and every live
//!   guest Precision Touchpad device's enabled state, resets in-flight guest
//!   touchpad gestures when disabled, and returns `TRUE` preserving `LastError`.
//! - `win32u!NtUserGetPrecisionTouchPadConfiguration(config: *mut u8) -> BOOL`:
//!   validates Win64 4-byte alignment and checked guest memory for the 24-byte
//!   (`0x18`) `TOUCHPAD_PARAMETERS_V0` buffer (`ERROR_NOACCESS = 998` on null,
//!   misaligned, or inaccessible/read-only memory), requires
//!   `versionNumber == 0` (`ERROR_CALL_NOT_IMPLEMENTED = 120` via
//!   `STATUS_NOT_IMPLEMENTED = 0xC0000002` on non-zero version), queries live
//!   guest Precision Touchpad & external-mouse device presence, encodes the
//!   24-byte V0 payload atomically, and returns `TRUE` preserving `LastError`.
//! - `win32u!NtUserSetPrecisionTouchPadConfiguration(config: *const u8) -> BOOL`:
//!   validates Win64 4-byte alignment and checked guest memory for the 24-byte
//!   `TOUCHPAD_PARAMETERS_V0` buffer (`ERROR_NOACCESS = 998` on fault),
//!   requires `versionNumber == 0` (`ERROR_CALL_NOT_IMPLEMENTED = 120` on
//!   non-zero version), persists all 16 `REG_DWORD` values under guest
//!   `HKCU\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad` before
//!   committing in-memory state (matching retail
//!   `_SetPrecisionTouchPadConfiguration` -> `WriteSettingValues` error gating
//!   and out-of-range field preservation), recomputes `touchpadActive`, and
//!   returns `TRUE` preserving `LastError`.
//! - `user32!#2548` (`-noname` `GetPrecisionTouchPadConfiguration`,
//!   `get_precision_touchpad_configuration`): forwards directly to
//!   `SystemParametersInfoW(SPI_GETTOUCHPADPARAMETERS = 0xAE, 0x2C, config, 0)`.
//! - `user32!#2549` (`-noname` `SetPrecisionTouchPadConfiguration`,
//!   `set_precision_touchpad_configuration`): forwards directly to
//!   `SystemParametersInfoW(SPI_SETTOUCHPADPARAMETERS = 0xAF, 0x2C, config,
//!   SPIF_UPDATEINIFILE | SPIF_SENDCHANGE = 3)`.
//!
//! # Genuine guest device and input path (zero host hardware/policy changes)
//! - Tracks live guest Precision Touchpad devices created via
//!   `NtUserInitializeInputDeviceInjection(page = 0x0D, ca_usage = 0x05, ...)`
//!   (plus any connected guest `misc::hid` `(0x0D, 0x05)` device) and live
//!   guest external mouse presence (`user32::input::FAKE_MOUSE_DEVICE`),
//!   dynamically populating `touchpadPresent`, `maxSupportedContacts`,
//!   `externalMousePresent`, `touchpadEnabled`, `touchpadActive`,
//!   `feedbackSupported`, and `clickForceSupported`.
//! - Processes live guest Precision Touchpad HID frames (`NtUserInjectDeviceInput`
//!   -> `on_input_device_report`) entirely inside the guest desktop:
//!   - Suppresses ALL touchpad raw HID (`WM_INPUT`) and synthesized mouse/wheel
//!     output when disabled via `NtUserEnableTouchPad(FALSE)` or inactive
//!     (`allowActiveWhenMousePresent == 0` while a guest external mouse is
//!     present).
//!   - Scales 1-finger cursor movement by `cursorSpeed` (`1..=20`, default `10`).
//!   - Synthesizes 1-finger tap left-click (`WM_LBUTTONDOWN`/`WM_LBUTTONUP`)
//!     iff `tapEnabled != 0`.
//!   - Synthesizes 2-finger tap right-click (`WM_RBUTTONDOWN`/`WM_RBUTTONUP`)
//!     iff `twoFingerTapEnabled != 0`.
//!   - Classifies physical clickpad presses (`HID 0x09/0x01`) into right-click
//!     vs left-click using `rightClickZoneEnabled`, `rightClickZoneWidth`, and
//!     `rightClickZoneHeight` against the device's logical X/Y surface bounds.
//!   - Synthesizes 2-finger pan (`WM_MOUSEWHEEL` / `WM_MOUSEHWHEEL` with
//!     `[IMDT_TOUCHPAD, IMO_INJECTED]` provenance via
//!     `input::inject::touchpad_wheel`) gated by `panEnabled` and sign-flipped
//!     by `scrollDirection`, without bypassing `BlockInput` or `WH_MOUSE_LL`.
//!   - Synthesizes 2-finger pinch/spread (`Ctrl + WM_MOUSEWHEEL`) gated by
//!     `zoomEnabled` through `input::inject::{keyboard, touchpad_wheel}`.
//!   - Applies Accidental Activation Prevention (`sensitivityLevel` `0..=4`)
//!     after accepted guest keyboard activity (`on_guest_key_activity`).
//! - `SPI_SETTOUCHPADPARAMETERS` with `SPIF_SENDCHANGE (2)` broadcasts
//!   `WM_SETTINGCHANGE (0x001A, wParam = 0xAF, lParam = 0)` to live guest
//!   top-level windows outside all locks, revalidating each `Weak<Window>`
//!   identity (`w.hwnd`, `!destroying`, `!message_only`, and live table slot
//!   `Arc::ptr_eq`) before every callback with bounded reentrancy depth.
//! - `filter_touchpad_wheel` filters guest trackpad wheel events on the
//!   existing `user32::input` wheel path without mutating host macOS hardware
//!   or trackpad settings.
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 10 `10.0.10240.18394` `user32.dll` + `user32.pdb`
//!   (`C8B24324E0A0473D81F3C7C9ABA2064D`):
//!   - `#2544` (`0x33970`, `-noname`): `NtUserEnableTouchPad`
//!   - `#2548` (`0x33c90`, `-noname`): `NtUserGetPrecisionTouchPadConfiguration`
//!   - `#2549` (`0x34530`, `-noname`): `NtUserSetPrecisionTouchPadConfiguration`
//! - Windows 10 `10.0.14393.1480` `win32kfull.sys` + `win32kfull.pdb`
//!   (`74D1085B956D4975860DC776FB4115FD`):
//!   - `NtUserGetPrecisionTouchPadConfiguration` (`0xb330..0xb42c`): 1 arg
//!     `TOUCHPAD_PARAMETERS_V0*`, 4-byte native alignment probe
//!     (`ExRaiseDatatypeMisalignment`), `versionNumber != 0` ->
//!     `UserSetLastStatus(0xC0000002)` (`ERROR_CALL_NOT_IMPLEMENTED = 120`),
//!     `ProbeForWrite(0x18)`, copies 24 bytes.
//!   - `NtUserSetPrecisionTouchPadConfiguration` (`0x21c5a0..0x21c7b0`): 1 arg
//!     `TOUCHPAD_PARAMETERS_V0*`, 4-byte alignment probe, `versionNumber != 0`
//!     -> `0xC0000002`, copies `0x18` bytes, calls `_SetPrecisionTouchPadConfiguration`
//!     (`0x2267d0`), SEH maps faults via `RtlNtStatusToDosError`.
//!   - `NtUserEnableTouchPad` (`0x214560..0x2145f0`): 1 arg `BOOL`, `test edi,
//!     edi; setne bl`, calls `EnablePTPDevices` (`0x1cc5f4`).
//!   - `gaTouchPadSettings` (`0x3206e0`) & registry key
//!     `\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad` (`0x146e50`).
//! - Windows 10 `10.0.17763.802` `win32kbase.sys`:
//!   - `NtUserGetPrecisionTouchPadConfiguration` (`0x2c70..0x2d82`),
//!     `NtUserSetPrecisionTouchPadConfiguration` (`0xfd2f0..0xfd494`),
//!     `NtUserEnableTouchPad` (`0xfa070`), `_GetPrecisionTouchPadConfiguration`
//!     (`0x4f600`): confirms V0 `0x18`-byte layout (`+0x0c` bit 6 =
//!     `touchpadPresent`) and `STATUS_NOT_IMPLEMENTED` on non-zero version.
//! - Windows 10 `10.0.16299.15` (`0x4110`/`0x42d0`/`0x4610`), Windows 11
//!   `10.0.22000.1455` (`0x93a0`/`0x9e20`/`0xbda0`, SSNs `0x1401`/`0x1455`/`0x1551`),
//!   and `10.0.22621.1078` (`0x94c0`/`0x9f60`/`0xbea0`, SSNs `0x1401`/`0x1456`/`0x1550`)
//!   `win32u.dll`: all three `NtUser*` exports are live syscalls.
//! - Windows 11 `10.0.26100.712` `user32.dll` + `user32.pdb`
//!   (`20E5AE406791F46E08CB670A76AD4B7B`):
//!   - `#2544` (`0x73650`, `-noname`): `jmp [__imp_NtUserEnableTouchPad]`.
//!   - `#2548` (`0x76bf0`, `-noname` `GetPrecisionTouchPadConfiguration`):
//!     `SystemParametersInfoW(0xAE, 0x2C, rcx, 0)`.
//!   - `#2549` (`0x76c10`, `-noname` `SetPrecisionTouchPadConfiguration`):
//!     `SystemParametersInfoW(0xAF, 0x2C, rcx, 3)`.
//!   - Zero ordinal reuse across `10240`, `26100.712`, and `28000.1516`.
//! - Windows 11 `10.0.26100.863` `win32kbase.sys` + `win32kbase.pdb`
//!   (`6D76500C9E5AA59812CC93815DB95EA2`) and `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA`):
//!   - `NtUserEnableTouchPad` (`0x1d36c0..0x1d37af`) -> `EnablePTPDevices`
//!     (`0x1cd7c0..0x1cd8d7`) -> `AccessPTPEnabledStatus` (`0xd2f60`,
//!     `PrecisionTouchPad\Status\Enabled`): succeeds even with zero PTP devices
//!     attached, updates `gPTPEnabled` (`session+0x148`) and every live PTP
//!     device enable flag.
//!   - `NtUserSystemParametersInfo` (`0x1a9a69..0x1a9da0`) &
//!     `xxxSystemParametersInfo` (`0xd0334..0xd044e`): `SPI_GETTOUCHPADPARAMETERS`
//!     (`0xAE`) & `SPI_SETTOUCHPADPARAMETERS` (`0xAF`) enforce 4-byte native
//!     alignment, accept `version == 0` with `uiParam == 0x18` and `version == 1`
//!     with `uiParam == 0x2C` (else `ERROR_INVALID_PARAMETER = 87`), and call
//!     `_GetPrecisionTouchPadConfiguration` (`0xd0b10`) /
//!     `_SetPrecisionTouchPadConfiguration` (`0x1bc178`) + `ApiSetEditionxxxBroadcastSPIChange`
//!     (`0xd03e8`).
//!   - `InitializeTouchPadSysParams` (`win32kfull 0x2b3280`): defaults
//!     `versionNumber = 1`, `status = 0x10`, `settings = 0x1bf`,
//!     `sensitivityLevel = 2`, `cursorSpeed = 10`, `feedbackIntensity = 50`,
//!     `clickForceSensitivity = 50`, `rightClickZoneWidth = 0`,
//!     `rightClickZoneHeight = 0`.
//!   - `UpdateTPCurrentActiveState` (`0xd2120`) & `UpdateMouseConnectionState`
//!     (`0xd21e8`): `touchpadActive = allowActiveWhenMousePresent || !externalMousePresent`.
//!   - `IsValidMouseSensitivity` (`0x1841f0`): `1..=20` (`(v - 1) <= 0x13`).
//!   - `TryUpdatePTPConfigFromRegistry` (`0xd2510`): 16 `REG_DWORD` values under
//!     `Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad`.
//!   - `NtUserSetFeatureReportResponse` (`0x1d6070..0x1d64a9`), SEH filter
//!     (`0x2559a3` -> `SetLastNtError` `0x1024c4`), `RIMIDEResetPointerDeviceMaxCount`
//!     (`0x1fa970..0x1faa61`), and `NtUserInjectDeviceInput` (`0x17fedc..0x17fee2`):
//!     validates `count` `1..=7`, probes 4-byte alignment + `count * 12` bytes
//!     under SEH (`ERROR_NOACCESS`), requires live IDE pointer device
//!     (`DEVICEINFO+0xc8 & 0x80`, `[r15+0x16c] == 3`) before first input report
//!     (`[r14+0x1c8]->[rax+0x10] == 0`), accepts `(0x0D, 0x55)` contact max
//!     `1..=5` on PTP (internal type `7`, reflected in `_GetPrecisionTouchPadConfiguration`
//!     `0xd0bf2`), and maps all validation/handle/post-report failures to
//!     `ERROR_INVALID_PARAMETER` (`0x57`).
//!   - Retail `user32.dll!SetFeatureReportResponse`: Win11 (`26100`) ord `2326`
//!     RVA `0x756b0` tail-jumps directly to `win32u!NtUserSetFeatureReportResponse`;
//!     Win10 `10240` ord `2275` RVA `0x34450` invokes syscall `0x1425`.
//!
//! # Lock ordering
//! Strictly `INPUT_DEVICES -> PTP_STATE`. `PTP_STATE` is strictly leaf-level:
//! it is never held while calling `advapi32`, `misc::hid`, `user32::window`,
//! `user32::message`, `user32::input::ext`, `user32::input::inject`, or any
//! guest callback.

use crate::advapi32::{self, RegCloseKey, RegCreateKeyExW};
use crate::kernel32::memory;
use crate::misc::hid;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, HWND, TRUE};
use crate::user32::input::ext::{InputInjectionValue, UsageProperties};
use crate::user32::{input, message, misc, set_error, window, WPARAM};
use std::cell::Cell;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Instant;

mod downlevel;
pub use downlevel::NtUserDownlevelTouchpad;
pub(crate) use downlevel::{
    forget_downlevel_thread, on_window_destroyed, on_window_touchpad_unregistered,
    DownlevelFrameLookup, TouchpadContactSample,
};

/// `SystemParametersInfoW` action codes (`winuser.h`, `win32kbase 26100` `0x1a9a69`).
pub(crate) const SPI_GETTOUCHPADPARAMETERS: u32 = 0x00AE;
pub(crate) const SPI_SETTOUCHPADPARAMETERS: u32 = 0x00AF;

const SPIF_UPDATEINIFILE: u32 = 0x0001;
const SPIF_SENDCHANGE: u32 = 0x0002;
const WM_SETTINGCHANGE: u32 = 0x001A;
const SMTO_ABORTIFHUNG: u32 = 0x0002;

const TOUCHPAD_PARAMETERS_V0_SIZE: usize = 0x18; // 24 bytes
const TOUCHPAD_PARAMETERS_V1_SIZE: usize = 0x2C; // 44 bytes

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const KEY_WRITE: u32 = 0x0002_0006;

const REG_PTP_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad";
const REG_PTP_STATUS_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad\\Status";

// V1 status bitfield (`+0x0c`, output-only).
const V1_STATUS_TOUCHPAD_PRESENT: u32 = 1 << 0;
const V1_STATUS_LEGACY_PRESENT: u32 = 1 << 1;
const V1_STATUS_EXTERNAL_MOUSE_PRESENT: u32 = 1 << 2;
const V1_STATUS_TOUCHPAD_ENABLED: u32 = 1 << 3;
const V1_STATUS_TOUCHPAD_ACTIVE: u32 = 1 << 4;
const V1_STATUS_FEEDBACK_SUPPORTED: u32 = 1 << 5;
const V1_STATUS_CLICK_FORCE_SUPPORTED: u32 = 1 << 6;

// V1 settings bitfield (`+0x10`, bits 0..=9).
const V1_SET_ALLOW_WITH_MOUSE: u32 = 1 << 0;
const V1_SET_FEEDBACK_ENABLED: u32 = 1 << 1;
const V1_SET_TAP_ENABLED: u32 = 1 << 2;
const V1_SET_TAP_AND_DRAG: u32 = 1 << 3;
const V1_SET_TWO_FINGER_TAP: u32 = 1 << 4;
const V1_SET_RIGHT_CLICK_ZONE: u32 = 1 << 5;
const V1_SET_HONOR_MOUSE_ACCEL: u32 = 1 << 6;
const V1_SET_PAN_ENABLED: u32 = 1 << 7;
const V1_SET_ZOOM_ENABLED: u32 = 1 << 8;
const V1_SET_SCROLL_DIRECTION: u32 = 1 << 9;
const V1_SET_WRITABLE_MASK: u32 = 0x0000_03FF;
/// Retail default (`win32kfull 26100` `InitializeTouchPadSysParams` `0x2b32fa`):
/// all bits 0..=8 except bit 6 (`HonorMouseAccelSetting`), plus bit 9 = 0.
const V1_SET_DEFAULT: u32 = 0x0000_01BF;

// V0 flags0 (`+0x0c`) and flags1 (`+0x14`) bits (`win32kfull 14393`, `win32kbase 17763`/`26100`).
const V0_F0_TOUCHPAD_ENABLED: u32 = 1 << 0;
const V0_F0_SCROLL_DIRECTION: u32 = 1 << 3;
const V0_F0_LEGACY_PRESENT: u32 = 1 << 4;
const V0_F0_TOUCHPAD_PRESENT: u32 = 1 << 6;
const V0_F0_PAN_ENABLED: u32 = 1 << 7;
const V0_F0_ZOOM_ENABLED: u32 = 1 << 8;
const V0_F0_TAP_ENABLED: u32 = 1 << 9;
const V0_F0_TWO_FINGER_TAP: u32 = 1 << 10;

const V0_F1_ALLOW_WITH_MOUSE: u32 = 1 << 0;
const V0_F1_RIGHT_CLICK_ZONE: u32 = 1 << 1;
const V0_F1_TAP_AND_DRAG: u32 = 1 << 2;
const V0_F1_TOUCHPAD_ACTIVE: u32 = 1 << 3;
const V0_F1_EXTERNAL_MOUSE_PRESENT: u32 = 1 << 4;
const V0_F1_FOUR_PLUS_CONTACTS: u32 = 1 << 5;
const V0_F1_HONOR_MOUSE_ACCEL: u32 = 1 << 6;
const V0_F1_FEEDBACK_SUPPORTED: u32 = 1 << 7;
const V0_F1_FEEDBACK_ENABLED: u32 = 1 << 24;
const V0_F1_CLICK_FORCE_SUPPORTED: u32 = 1 << 25;

// HID Precision Touchpad usages (`Microsoft Precision Touchpad Required HID Top-Level Collections`).
const HID_PAGE_GENERIC_DESKTOP: u16 = 0x01;
const HID_USAGE_X: u16 = 0x30;
const HID_USAGE_Y: u16 = 0x31;
const HID_PAGE_BUTTON: u16 = 0x09;
const HID_USAGE_BUTTON_1: u16 = 0x01;
const HID_PAGE_DIGITIZER: u16 = 0x0D;
const HID_USAGE_TOUCH_PAD: u16 = 0x05;
const HID_USAGE_TIP_PRESSURE: u16 = 0x30;
const HID_USAGE_TIP_SWITCH: u16 = 0x42;
const HID_USAGE_CONFIDENCE: u16 = 0x47;
const HID_USAGE_CONTACT_ID: u16 = 0x51;
const HID_USAGE_CONTACT_COUNT: u16 = 0x54;
const HID_USAGE_CONTACT_COUNT_MAX: u16 = 0x55;
const HID_PAGE_HAPTICS: u16 = 0x0E;

const MAX_PTP_DEVICES: usize = 64;
const MAX_PTP_CONTACTS: u32 = 5;
const MAX_FEATURE_REPORT_VALUES: u32 = 7;
const INPUT_INJECTION_VALUE_SIZE: usize = std::mem::size_of::<InputInjectionValue>();
const MAX_DEVICE_USAGES: usize = 256;
const MAX_FRAME_VALUES: usize = 256;
const MAX_BROADCAST_DEPTH: u32 = 4;

const _: () = assert!(INPUT_INJECTION_VALUE_SIZE == 12);

const MOUSEEVENTF_MOVE: u32 = 0x0001;
const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const VK_CONTROL: u16 = 0x11;
const WHEEL_DELTA: i16 = 120;

thread_local! {
    static BROADCAST_DEPTH: Cell<u32> = const { Cell::new(0) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CanonicalPtpConfig {
    settings: u32,
    sensitivity_level: u32,
    cursor_speed: u32,
    feedback_intensity: u32,
    click_force_sensitivity: u32,
    right_click_zone_width: u32,
    right_click_zone_height: u32,
}

impl Default for CanonicalPtpConfig {
    fn default() -> Self {
        Self {
            settings: V1_SET_DEFAULT,
            sensitivity_level: 2, // TOUCHPAD_SENSITIVITY_LEVEL_MEDIUM_SENSITIVITY
            cursor_speed: 10,
            feedback_intensity: 50,
            click_force_sensitivity: 50,
            right_click_zone_width: 0,
            right_click_zone_height: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SurfaceBounds {
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
}

impl Default for SurfaceBounds {
    fn default() -> Self {
        Self {
            min_x: 0,
            max_x: 1000,
            min_y: 0,
            max_y: 1000,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ContactPoint {
    id: u32,
    x: i32,
    y: i32,
}

#[derive(Clone, Debug, Default)]
struct GestureTracker {
    active_contacts: Vec<ContactPoint>,
    stroke_origin: Vec<ContactPoint>,
    max_contacts_in_stroke: usize,
    moved: bool,
    button_down: bool,
    button_is_right: bool,
    button_pressed_in_stroke: bool,
    aap_suppressed_stroke: bool,
}

impl GestureTracker {
    fn reset(&mut self) {
        self.active_contacts.clear();
        self.stroke_origin.clear();
        self.max_contacts_in_stroke = 0;
        self.moved = false;
        self.button_down = false;
        self.button_is_right = false;
        self.button_pressed_in_stroke = false;
        self.aap_suppressed_stroke = false;
    }
}

#[derive(Clone, Debug)]
struct GuestPtpDevice {
    live: Weak<()>,
    usages: Arc<[UsageProperties]>,
    cursor: u32,
    extended: PtpExtendedProperties,
    max_contacts: u32,
    bounds: SurfaceBounds,
    feedback_supported: bool,
    click_force_supported: bool,
    enabled: bool,
    received_input_report: bool,
    tracker: GestureTracker,
    ptp_pointer_session: Option<downlevel::PtpPointerSession>,
}

/// Hardware properties populated on synthetic device creation, distinct
/// from the user preferences changed through SystemParametersInfo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PtpExtendedProperties {
    pub curtain: [i32; 4],
    pub super_curtain: [i32; 4],
    pub rcz_width: u32,
    pub rcz_height: u32,
    pub aap_enabled: u32,
    pub prop4: [u8; 16],
    pub prop5: [u8; 16],
    pub prop6: [u8; 16],
    pub gesture_only: u32,
}

pub(crate) struct LivePtpDevice {
    pub handle: usize,
    pub live: Weak<()>,
    pub usages: Arc<[UsageProperties]>,
    pub cursor: u32,
    pub max_contacts: u32,
    pub extended: PtpExtendedProperties,
}

impl GuestPtpDevice {
    fn snapshot(&self, handle: usize) -> Option<LivePtpDevice> {
        let _pin = self.live.upgrade()?;
        Some(LivePtpDevice {
            handle,
            live: self.live.clone(),
            usages: self.usages.clone(),
            cursor: self.cursor,
            max_contacts: self.max_contacts,
            extended: self.extended,
        })
    }
}

pub(crate) fn live_ptp_device(handle: usize) -> Option<LivePtpDevice> {
    let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.devices.get(&handle)?.snapshot(handle)
}

pub(crate) fn live_ptp_devices() -> Vec<LivePtpDevice> {
    let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut devices: Vec<_> = st.devices.iter()
        .filter_map(|(&handle, dev)| dev.snapshot(handle)).collect();
    devices.sort_unstable_by_key(|dev| dev.cursor);
    devices
}

#[derive(Clone, Copy, Debug)]
struct DeviceTopology {
    touchpad_present: bool,
    legacy_present: bool,
    max_supported_contacts: u32,
    feedback_supported: bool,
    click_force_supported: bool,
    external_mouse_present: bool,
}

struct PtpState {
    registry_loaded: bool,
    touchpad_enabled: bool,
    legacy_touchpad_features: u32,
    config: CanonicalPtpConfig,
    devices: HashMap<usize, GuestPtpDevice>,
    downlevel_cache: HashMap<u32, downlevel::DownlevelCacheEntry>,
    next_pointer_id: u32,
    last_key_activity: Option<Instant>,
}

impl PtpState {
    fn new() -> Self {
        Self {
            registry_loaded: false,
            touchpad_enabled: true,
            legacy_touchpad_features: 0,
            config: CanonicalPtpConfig::default(),
            devices: HashMap::new(),
            downlevel_cache: HashMap::new(),
            next_pointer_id: 0x8000,
            last_key_activity: None,
        }
    }

    fn prune_dead_devices(&mut self) {
        self.devices.retain(|_, dev| dev.live.upgrade().is_some());
        self.downlevel_cache.retain(|_, entry| {
            entry.live.upgrade().is_some()
                && entry.registration.upgrade().is_some()
                && self
                    .devices
                    .get(&entry.device_id)
                    .is_some_and(|d| Weak::ptr_eq(&d.live, &entry.live))
        });
    }

    fn is_active(&self, external_mouse_present: bool) -> bool {
        (self.config.settings & V1_SET_ALLOW_WITH_MOUSE) != 0 || !external_mouse_present
    }
}

static PTP_STATE: LazyLock<Mutex<PtpState>> = LazyLock::new(|| Mutex::new(PtpState::new()));
// Order registry publication and the corresponding in-memory update across
// competing setters. Never hold this across a WM_SETTINGCHANGE callback.
static SETTINGS_WRITE: Mutex<()> = Mutex::new(());

#[inline]
fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

#[inline]
fn rd_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn wr_u32_le(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
unsafe fn read_guest_exact(ptr: *const u8, dst: &mut [u8]) -> bool {
    let addr = ptr as usize;
    addr > u16::MAX as usize
        && memory::guest_io_accessible(addr, dst.len(), false)
        && memory::read_guest_io_bytes(ptr, dst).is_ok()
}

#[inline]
unsafe fn write_guest_exact(ptr: *mut u8, src: &[u8]) -> bool {
    let addr = ptr as usize;
    addr > u16::MAX as usize
        && memory::guest_io_accessible(addr, src.len(), true)
        && memory::write_guest_io_bytes(ptr, src).is_ok()
}

/// Loads guest registry defaults once (outside `PTP_STATE`) mirroring retail
/// `win32kbase!TryUpdatePTPConfigFromRegistry` (`0xd2510`) and
/// `AccessPTPEnabledStatus` (`0xd2f60`). Preserves `LastError`.
fn ensure_registry_loaded() {
    {
        let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if st.registry_loaded {
            return;
        }
    }

    let saved_err = teb::last_error();
    let mut hive_error = false;
    let mut read_dw = |sub: &str, name: &str| -> Option<u32> {
        match advapi32::registry_dword(false, sub, name) {
            Ok(v) => v,
            Err(code) if code == err::ERROR_INVALID_DATA => None,
            Err(_) => {
                hive_error = true;
                None
            }
        }
    };

    let reg_enabled = read_dw(REG_PTP_STATUS_SUBKEY, "Enabled");
    let aap = read_dw(REG_PTP_SUBKEY, "AAPThreshold");
    let speed = read_dw(REG_PTP_SUBKEY, "CursorSpeed");
    let fb_int = read_dw(REG_PTP_SUBKEY, "FeedbackIntensity");
    let cf_sens = read_dw(REG_PTP_SUBKEY, "ClickForceSensitivity");
    let rc_w = read_dw(REG_PTP_SUBKEY, "RightClickZoneWidth");
    let rc_h = read_dw(REG_PTP_SUBKEY, "RightClickZoneHeight");

    const BOOL_KEYS: [(&str, u32); 10] = [
        ("LeaveOnWithMouse", V1_SET_ALLOW_WITH_MOUSE),
        ("FeedbackEnabled", V1_SET_FEEDBACK_ENABLED),
        ("TapsEnabled", V1_SET_TAP_ENABLED),
        ("TapAndDrag", V1_SET_TAP_AND_DRAG),
        ("TwoFingerTapEnabled", V1_SET_TWO_FINGER_TAP),
        ("RightClickZoneEnabled", V1_SET_RIGHT_CLICK_ZONE),
        ("HonorMouseAccelSetting", V1_SET_HONOR_MOUSE_ACCEL),
        ("PanEnabled", V1_SET_PAN_ENABLED),
        ("ZoomEnabled", V1_SET_ZOOM_ENABLED),
        ("ScrollDirection", V1_SET_SCROLL_DIRECTION),
    ];
    let mut bool_overrides = [None::<bool>; 10];
    for (idx, &(name, _)) in BOOL_KEYS.iter().enumerate() {
        bool_overrides[idx] = read_dw(REG_PTP_SUBKEY, name).map(|v| v != 0);
    }
    teb::set_last_error(saved_err);

    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if st.registry_loaded {
        return;
    }
    if let Some(en) = reg_enabled {
        let on = en != 0;
        st.touchpad_enabled = on;
        for dev in st.devices.values_mut() {
            dev.enabled = on;
            if !on {
                dev.tracker.reset();
                dev.ptp_pointer_session = None;
            }
        }
    }
    if let Some(v) = aap.filter(|&v| v <= 4) {
        st.config.sensitivity_level = v;
    }
    if let Some(v) = speed.filter(|&v| (1..=20).contains(&v)) {
        st.config.cursor_speed = v;
    }
    if let Some(v) = fb_int.filter(|&v| v <= 100) {
        st.config.feedback_intensity = v;
    }
    if let Some(v) = cf_sens.filter(|&v| v <= 100) {
        st.config.click_force_sensitivity = v;
    }
    if let Some(v) = rc_w.filter(|&v| v <= 100) {
        st.config.right_click_zone_width = v;
    }
    if let Some(v) = rc_h.filter(|&v| v <= 100) {
        st.config.right_click_zone_height = v;
    }
    for (idx, &(_, bit)) in BOOL_KEYS.iter().enumerate() {
        if let Some(on) = bool_overrides[idx] {
            if on {
                st.config.settings |= bit;
            } else {
                st.config.settings &= !bit;
            }
        }
    }
    if !hive_error {
        st.registry_loaded = true;
    }
}

/// Persists `HKCU\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad\Status\Enabled`
/// (`REG_DWORD`) without touching host preferences. Restores `LastError` and
/// returns any Win32 registry error code instead of masking failures.
unsafe fn persist_settings(key: &str, entries: &[(&str, u32)]) -> Result<(), u32> {
    let saved_err = teb::last_error();
    let sub = to_wide_z(key);
    let mut hkey: HANDLE = null_mut();
    let rc = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        sub.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_WRITE,
        null_mut(),
        &mut hkey,
        null_mut(),
    );
    if rc != 0 {
        teb::set_last_error(saved_err);
        return Err(rc);
    }
    if hkey.is_null() {
        teb::set_last_error(saved_err);
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let result = advapi32::set_registry_dwords(hkey, entries);
    let _ = RegCloseKey(hkey);
    teb::set_last_error(saved_err);
    result
}

/// Persists all 16 retail `gaTouchPadSettings` `REG_DWORD` values under guest
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad` without
/// touching host preferences. Restores `LastError` and returns the first Win32
/// registry error code on failure (`win32kbase!WriteSettingValues` `0x1c01d0660`).
unsafe fn persist_config_to_registry(cfg: CanonicalPtpConfig) -> Result<(), u32> {
    let entries: [(&str, u32); 16] = [
        ("AAPThreshold", cfg.sensitivity_level),
        ("CursorSpeed", cfg.cursor_speed),
        ("FeedbackIntensity", cfg.feedback_intensity),
        ("ClickForceSensitivity", cfg.click_force_sensitivity),
        (
            "LeaveOnWithMouse",
            ((cfg.settings & V1_SET_ALLOW_WITH_MOUSE) != 0) as u32,
        ),
        (
            "FeedbackEnabled",
            ((cfg.settings & V1_SET_FEEDBACK_ENABLED) != 0) as u32,
        ),
        (
            "TapsEnabled",
            ((cfg.settings & V1_SET_TAP_ENABLED) != 0) as u32,
        ),
        (
            "TapAndDrag",
            ((cfg.settings & V1_SET_TAP_AND_DRAG) != 0) as u32,
        ),
        (
            "TwoFingerTapEnabled",
            ((cfg.settings & V1_SET_TWO_FINGER_TAP) != 0) as u32,
        ),
        (
            "RightClickZoneEnabled",
            ((cfg.settings & V1_SET_RIGHT_CLICK_ZONE) != 0) as u32,
        ),
        (
            "HonorMouseAccelSetting",
            ((cfg.settings & V1_SET_HONOR_MOUSE_ACCEL) != 0) as u32,
        ),
        (
            "PanEnabled",
            ((cfg.settings & V1_SET_PAN_ENABLED) != 0) as u32,
        ),
        (
            "ZoomEnabled",
            ((cfg.settings & V1_SET_ZOOM_ENABLED) != 0) as u32,
        ),
        (
            "ScrollDirection",
            ((cfg.settings & V1_SET_SCROLL_DIRECTION) != 0) as u32,
        ),
        ("RightClickZoneWidth", cfg.right_click_zone_width),
        ("RightClickZoneHeight", cfg.right_click_zone_height),
    ];
    persist_settings(REG_PTP_SUBKEY, &entries)
}

/// Queries live guest Precision Touchpad and external-mouse topology without
/// holding `PTP_STATE` while calling `misc::hid` or `user32::input`.
fn query_guest_topology() -> DeviceTopology {
    let hid_devices = hid::devices();
    let mut hid_ptp_present = false;
    let mut hid_max_contacts = 0u32;
    for d in &hid_devices {
        if d.connected()
            && d.caps.usage_page == HID_PAGE_DIGITIZER
            && d.caps.usage == HID_USAGE_TOUCH_PAD
        {
            hid_ptp_present = true;
            hid_max_contacts = hid_max_contacts.max(MAX_PTP_CONTACTS);
        }
    }
    let external_mouse_present = input::resolve_raw_input_device(input::FAKE_MOUSE_DEVICE).is_some();

    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.prune_dead_devices();
    let mut touchpad_present = hid_ptp_present;
    let mut max_supported_contacts = hid_max_contacts;
    let mut feedback_supported = false;
    let mut click_force_supported = false;
    for dev in st.devices.values() {
        // SPI and GetPointerDevices must agree on which collections qualify.
        if !super::prop315::has_required_ptp_usages(&dev.usages) {
            continue;
        }
        touchpad_present = true;
        max_supported_contacts = max_supported_contacts.max(dev.max_contacts);
        feedback_supported |= dev.feedback_supported;
        click_force_supported |= dev.click_force_supported;
    }
    DeviceTopology {
        touchpad_present,
        legacy_present: false,
        max_supported_contacts,
        feedback_supported,
        click_force_supported,
        external_mouse_present,
    }
}

fn compute_v1_status(st: &PtpState, topo: DeviceTopology) -> u32 {
    let mut status = 0u32;
    if topo.touchpad_present {
        status |= V1_STATUS_TOUCHPAD_PRESENT;
    }
    if topo.legacy_present {
        status |= V1_STATUS_LEGACY_PRESENT;
    }
    if topo.external_mouse_present {
        status |= V1_STATUS_EXTERNAL_MOUSE_PRESENT;
    }
    if st.touchpad_enabled {
        status |= V1_STATUS_TOUCHPAD_ENABLED;
    }
    if st.is_active(topo.external_mouse_present) {
        status |= V1_STATUS_TOUCHPAD_ACTIVE;
    }
    if topo.feedback_supported {
        status |= V1_STATUS_FEEDBACK_SUPPORTED;
    }
    if topo.click_force_supported {
        status |= V1_STATUS_CLICK_FORCE_SUPPORTED;
    }
    status
}

fn encode_v1(st: &PtpState, topo: DeviceTopology) -> [u8; TOUCHPAD_PARAMETERS_V1_SIZE] {
    let status = compute_v1_status(st, topo);
    let mut sens = st.config.sensitivity_level;
    if sens == 4 && topo.legacy_present && !topo.touchpad_present {
        sens = 3;
    }
    let mut out = [0u8; TOUCHPAD_PARAMETERS_V1_SIZE];
    wr_u32_le(&mut out, 0x00, 1);
    wr_u32_le(&mut out, 0x04, topo.max_supported_contacts);
    wr_u32_le(&mut out, 0x08, st.legacy_touchpad_features);
    wr_u32_le(&mut out, 0x0c, status);
    wr_u32_le(&mut out, 0x10, st.config.settings & V1_SET_WRITABLE_MASK);
    wr_u32_le(&mut out, 0x14, sens);
    wr_u32_le(&mut out, 0x18, st.config.cursor_speed);
    wr_u32_le(&mut out, 0x1c, st.config.feedback_intensity);
    wr_u32_le(&mut out, 0x20, st.config.click_force_sensitivity);
    wr_u32_le(&mut out, 0x24, st.config.right_click_zone_width);
    wr_u32_le(&mut out, 0x28, st.config.right_click_zone_height);
    out
}

fn encode_v0(st: &PtpState, topo: DeviceTopology) -> [u8; TOUCHPAD_PARAMETERS_V0_SIZE] {
    let cfg = st.config;
    let active = st.is_active(topo.external_mouse_present);
    let mut sens = cfg.sensitivity_level;
    if sens == 4 && topo.legacy_present && !topo.touchpad_present {
        sens = 3;
    }

    let mut f0 = 0u32;
    if st.touchpad_enabled {
        f0 |= V0_F0_TOUCHPAD_ENABLED;
    }
    if (cfg.settings & V1_SET_SCROLL_DIRECTION) != 0 {
        f0 |= V0_F0_SCROLL_DIRECTION;
    }
    if topo.legacy_present {
        f0 |= V0_F0_LEGACY_PRESENT;
    }
    if topo.touchpad_present {
        f0 |= V0_F0_TOUCHPAD_PRESENT;
    }
    if (cfg.settings & V1_SET_PAN_ENABLED) != 0 {
        f0 |= V0_F0_PAN_ENABLED;
    }
    if (cfg.settings & V1_SET_ZOOM_ENABLED) != 0 {
        f0 |= V0_F0_ZOOM_ENABLED;
    }
    if (cfg.settings & V1_SET_TAP_ENABLED) != 0 {
        f0 |= V0_F0_TAP_ENABLED;
    }
    if (cfg.settings & V1_SET_TWO_FINGER_TAP) != 0 {
        f0 |= V0_F0_TWO_FINGER_TAP;
    }

    let mut f1 = 0u32;
    if (cfg.settings & V1_SET_ALLOW_WITH_MOUSE) != 0 {
        f1 |= V0_F1_ALLOW_WITH_MOUSE;
    }
    if (cfg.settings & V1_SET_RIGHT_CLICK_ZONE) != 0 {
        f1 |= V0_F1_RIGHT_CLICK_ZONE;
    }
    if (cfg.settings & V1_SET_TAP_AND_DRAG) != 0 {
        f1 |= V0_F1_TAP_AND_DRAG;
    }
    if active {
        f1 |= V0_F1_TOUCHPAD_ACTIVE;
    }
    if topo.external_mouse_present {
        f1 |= V0_F1_EXTERNAL_MOUSE_PRESENT;
    }
    if topo.max_supported_contacts >= 4 {
        f1 |= V0_F1_FOUR_PLUS_CONTACTS;
    }
    if (cfg.settings & V1_SET_HONOR_MOUSE_ACCEL) != 0 {
        f1 |= V0_F1_HONOR_MOUSE_ACCEL;
    }
    if topo.feedback_supported {
        f1 |= V0_F1_FEEDBACK_SUPPORTED;
    }
    f1 |= (cfg.feedback_intensity & 0xFF) << 8;
    f1 |= (cfg.click_force_sensitivity & 0xFF) << 16;
    if (cfg.settings & V1_SET_FEEDBACK_ENABLED) != 0 {
        f1 |= V0_F1_FEEDBACK_ENABLED;
    }
    if topo.click_force_supported {
        f1 |= V0_F1_CLICK_FORCE_SUPPORTED;
    }

    let mut out = [0u8; TOUCHPAD_PARAMETERS_V0_SIZE];
    wr_u32_le(&mut out, 0x00, 0);
    wr_u32_le(&mut out, 0x04, st.legacy_touchpad_features);
    wr_u32_le(&mut out, 0x08, sens);
    wr_u32_le(&mut out, 0x0c, f0);
    wr_u32_le(&mut out, 0x10, cfg.cursor_speed);
    wr_u32_le(&mut out, 0x14, f1);
    out
}

fn apply_v0_to_config(cur: CanonicalPtpConfig, raw: &[u8; TOUCHPAD_PARAMETERS_V0_SIZE]) -> CanonicalPtpConfig {
    let sens = rd_u32_le(raw, 0x08);
    let f0 = rd_u32_le(raw, 0x0c);
    let speed = rd_u32_le(raw, 0x10);
    let f1 = rd_u32_le(raw, 0x14);
    // Retail win32kbase 26100 `0x1bc1ff..0x1bc204`: sign-extended `i8` bytes at +0x15 / +0x16,
    // checked unsigned `<= 0x64` so negative/out-of-range values keep the previous value.
    let fb_int = (raw[0x15] as i8) as i32 as u32;
    let cf_sens = (raw[0x16] as i8) as i32 as u32;

    let mut settings = 0u32;
    if (f1 & V0_F1_ALLOW_WITH_MOUSE) != 0 {
        settings |= V1_SET_ALLOW_WITH_MOUSE;
    }
    if (f1 & V0_F1_FEEDBACK_ENABLED) != 0 {
        settings |= V1_SET_FEEDBACK_ENABLED;
    }
    if (f0 & V0_F0_TAP_ENABLED) != 0 {
        settings |= V1_SET_TAP_ENABLED;
    }
    if (f1 & V0_F1_TAP_AND_DRAG) != 0 {
        settings |= V1_SET_TAP_AND_DRAG;
    }
    if (f0 & V0_F0_TWO_FINGER_TAP) != 0 {
        settings |= V1_SET_TWO_FINGER_TAP;
    }
    if (f1 & V0_F1_RIGHT_CLICK_ZONE) != 0 {
        settings |= V1_SET_RIGHT_CLICK_ZONE;
    }
    if (f1 & V0_F1_HONOR_MOUSE_ACCEL) != 0 {
        settings |= V1_SET_HONOR_MOUSE_ACCEL;
    }
    if (f0 & V0_F0_PAN_ENABLED) != 0 {
        settings |= V1_SET_PAN_ENABLED;
    }
    if (f0 & V0_F0_ZOOM_ENABLED) != 0 {
        settings |= V1_SET_ZOOM_ENABLED;
    }
    if (f0 & V0_F0_SCROLL_DIRECTION) != 0 {
        settings |= V1_SET_SCROLL_DIRECTION;
    }

    CanonicalPtpConfig {
        settings,
        sensitivity_level: if sens <= 4 { sens } else { cur.sensitivity_level },
        cursor_speed: if (1..=20).contains(&speed) {
            speed
        } else {
            cur.cursor_speed
        },
        feedback_intensity: if fb_int <= 100 {
            fb_int
        } else {
            cur.feedback_intensity
        },
        click_force_sensitivity: if cf_sens <= 100 {
            cf_sens
        } else {
            cur.click_force_sensitivity
        },
        right_click_zone_width: cur.right_click_zone_width,
        right_click_zone_height: cur.right_click_zone_height,
    }
}

fn apply_v1_to_config(cur: CanonicalPtpConfig, raw: &[u8; TOUCHPAD_PARAMETERS_V1_SIZE]) -> CanonicalPtpConfig {
    let settings = rd_u32_le(raw, 0x10) & V1_SET_WRITABLE_MASK;
    let sens = rd_u32_le(raw, 0x14);
    let speed = rd_u32_le(raw, 0x18);
    let fb_int = rd_u32_le(raw, 0x1c);
    let cf_sens = rd_u32_le(raw, 0x20);
    let rc_w = rd_u32_le(raw, 0x24);
    let rc_h = rd_u32_le(raw, 0x28);

    CanonicalPtpConfig {
        settings,
        sensitivity_level: if sens <= 4 { sens } else { cur.sensitivity_level },
        cursor_speed: if (1..=20).contains(&speed) {
            speed
        } else {
            cur.cursor_speed
        },
        feedback_intensity: if fb_int <= 100 {
            fb_int
        } else {
            cur.feedback_intensity
        },
        click_force_sensitivity: if cf_sens <= 100 {
            cf_sens
        } else {
            cur.click_force_sensitivity
        },
        right_click_zone_width: if rc_w <= 100 {
            rc_w
        } else {
            cur.right_click_zone_width
        },
        right_click_zone_height: if rc_h <= 100 {
            rc_h
        } else {
            cur.right_click_zone_height
        },
    }
}

/// Broadcasts `WM_SETTINGCHANGE (0x001A, wParam = SPI_SETTOUCHPADPARAMETERS, lParam = 0)`
/// to live guest top-level windows with `Weak<Window>` revalidation before every
/// callback and bounded reentrancy depth. Never holds `PTP_STATE`.
unsafe fn broadcast_touchpad_setting_change() {
    let depth = BROADCAST_DEPTH.get();
    if depth >= MAX_BROADCAST_DEPTH {
        return;
    }
    struct DepthGuard(u32);
    impl Drop for DepthGuard {
        fn drop(&mut self) {
            BROADCAST_DEPTH.set(self.0);
        }
    }
    let _guard = DepthGuard(depth);
    BROADCAST_DEPTH.set(depth + 1);

    let targets: Vec<(usize, Weak<window::Window>)> = window::top_level_windows()
        .into_iter()
        .filter_map(|h| window::get(h).map(|w| (h, Arc::downgrade(&w))))
        .collect();

    let saved_err = teb::last_error();
    for (hwnd_val, weak) in targets {
        let Some(w) = weak.upgrade() else {
            continue;
        };
        if w.hwnd != hwnd_val {
            continue;
        }
        let alive = {
            let d = w.data();
            !d.destroying && !d.message_only
        };
        if !alive {
            continue;
        }
        let same_slot = window::get(hwnd_val).is_some_and(|cur| Arc::ptr_eq(&cur, &w));
        drop(w);
        if !same_slot {
            continue;
        }
        let mut res = 0usize;
        let _ = message::SendMessageTimeoutW(
            hwnd_val as HWND,
            WM_SETTINGCHANGE,
            SPI_SETTOUCHPADPARAMETERS as WPARAM,
            0,
            SMTO_ABORTIFHUNG,
            5000,
            &mut res,
        );
    }
    teb::set_last_error(saved_err);
}

// ===========================================================================
// Public win32u / user32 exports & SystemParametersInfo handlers
// ===========================================================================

/// Enables (`enable != 0`) or disables (`enable == 0`) guest Precision Touchpad
/// input (`win32kbase.sys` `26100.863` `0x1d36c0` -> `EnablePTPDevices`
/// `0x1cd7c0`; forwarded by `user32!#2544`).
pub unsafe extern "win64" fn NtUserEnableTouchPad(enable: BOOL) -> BOOL {
    let _write = SETTINGS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    ensure_registry_loaded();
    let enabled = enable != FALSE;
    if let Err(rc) = persist_settings(REG_PTP_STATUS_SUBKEY, &[("Enabled", enabled as u32)]) {
        return fail(rc);
    }
    {
        let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.prune_dead_devices();
        st.touchpad_enabled = enabled;
        for dev in st.devices.values_mut() {
            dev.enabled = enabled;
            if !enabled {
                dev.tracker.reset();
                dev.ptp_pointer_session = None;
            }
        }
    }
    TRUE
}

/// Reads the 24-byte (`0x18`) V0 Precision Touchpad configuration
/// (`win32kfull 14393` `0xb330`, `win32kbase 17763` `0x2c70`, `win32u 22000/22621`).
pub unsafe extern "win64" fn NtUserGetPrecisionTouchPadConfiguration(config: *mut u8) -> BOOL {
    if (config as usize) & 3 != 0 {
        return fail(err::ERROR_NOACCESS);
    }
    let mut ver_bytes = [0u8; 4];
    if !read_guest_exact(config as *const u8, &mut ver_bytes) {
        return fail(err::ERROR_NOACCESS);
    }
    let version = u32::from_le_bytes(ver_bytes);
    if version != 0 {
        return fail(err::ERROR_CALL_NOT_IMPLEMENTED);
    }

    ensure_registry_loaded();
    let topo = query_guest_topology();
    let encoded = {
        let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        encode_v0(&st, topo)
    };
    if !write_guest_exact(config, &encoded) {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

/// Applies a 24-byte (`0x18`) V0 Precision Touchpad configuration
/// (`win32kfull 14393` `0x21c5a0`, `win32kbase 17763` `0xfd2f0`, `win32u 22000/22621`).
pub unsafe extern "win64" fn NtUserSetPrecisionTouchPadConfiguration(config: *const u8) -> BOOL {
    if (config as usize) & 3 != 0 {
        return fail(err::ERROR_NOACCESS);
    }
    let mut ver_bytes = [0u8; 4];
    if !read_guest_exact(config, &mut ver_bytes) {
        return fail(err::ERROR_NOACCESS);
    }
    let version = u32::from_le_bytes(ver_bytes);
    if version != 0 {
        return fail(err::ERROR_CALL_NOT_IMPLEMENTED);
    }
    let mut raw = [0u8; TOUCHPAD_PARAMETERS_V0_SIZE];
    if !read_guest_exact(config, &mut raw) {
        return fail(err::ERROR_NOACCESS);
    }
    if rd_u32_le(&raw, 0) != version {
        return fail(err::ERROR_CALL_NOT_IMPLEMENTED);
    }
    let _write = SETTINGS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    ensure_registry_loaded();
    let next_cfg = {
        let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        apply_v0_to_config(st.config, &raw)
    };
    if let Err(rc) = persist_config_to_registry(next_cfg) {
        return fail(rc);
    }
    let topo = query_guest_topology();
    {
        let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.prune_dead_devices();
        st.config = next_cfg;
        if !st.is_active(topo.external_mouse_present) {
            for dev in st.devices.values_mut() {
                dev.tracker.reset();
                dev.ptp_pointer_session = None;
            }
        }
    }
    TRUE
}

/// Applies validated HID feature-report response values (`0x0D/0x55` Contact
/// Count Maximum `1..=5`) to a live guest synthetic Precision Touchpad before
/// its first `NtUserInjectDeviceInput` report (`win32kbase.sys` `26100.863`
/// `0x1d6070..0x1d64a9`, SEH `0x2559a3`, `RIMIDEResetPointerDeviceMaxCount`
/// `0x1fa970`).
pub unsafe extern "win64" fn NtUserSetFeatureReportResponse(
    device: HANDLE,
    values: *const u8,
    count: u32,
) -> BOOL {
    // Retail 0x1d61fa..0x1d6222: count in 1..=7 checked before probing `values`.
    if count == 0 || count > MAX_FEATURE_REPORT_VALUES {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Retail 0x1d6228..0x1d629c: injection capability / interactive station gate.
    if !misc::station::on_interactive_station() {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    // Retail 0x1d62a1..0x1d6325 + SEH 0x2559a3: native 4-byte alignment probe
    // (`ExRaiseDatatypeMisalignment`) and bounded copy (`12..=84` bytes) before
    // resolving `device`; faults map via `SetLastNtError` to `ERROR_NOACCESS`.
    if (values as usize) & 3 != 0 {
        return fail(err::ERROR_NOACCESS);
    }
    let byte_len = (count as usize) * INPUT_INJECTION_VALUE_SIZE;
    let mut raw = [0u8; (MAX_FEATURE_REPORT_VALUES as usize) * INPUT_INJECTION_VALUE_SIZE];
    if !read_guest_exact(values, &mut raw[..byte_len]) {
        return fail(err::ERROR_NOACCESS);
    }

    // Validate every entry up front so multi-entry updates are strictly atomic.
    // Retail 0x1d63a2..0x1d643d accepts Digitizer (0x0D) / Contact Count Max
    // (0x55) in 1..=5 for PTP (internal type 7). Pad Type (0x0D/0x59) only
    // feeds internal telemetry (`pPointerDeviceInfo+0x3c0` at `0x1b20f8`,
    // `0xd1dfc`) with no observable Win32 API or input effect, so it is
    // intentionally rejected.
    let mut next_max_contacts: Option<u32> = None;
    for i in 0..count as usize {
        let off = i * INPUT_INJECTION_VALUE_SIZE;
        let page = u16::from_le_bytes([raw[off], raw[off + 1]]);
        let usage = u16::from_le_bytes([raw[off + 2], raw[off + 3]]);
        let value = i32::from_le_bytes([raw[off + 4], raw[off + 5], raw[off + 6], raw[off + 7]]);
        if page != HID_PAGE_DIGITIZER || usage != HID_USAGE_CONTACT_COUNT_MAX {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        if !(1..=MAX_PTP_CONTACTS as i32).contains(&value) {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        next_max_contacts = Some(value as u32);
    }

    let handle = device as usize;
    if handle == 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.prune_dead_devices();
    let Some(dev) = st.devices.get_mut(&handle) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    let Some(_pin) = dev.live.upgrade() else {
        st.devices.remove(&handle);
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    if !super::prop315::has_required_ptp_usages(&dev.usages) || dev.received_input_report {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if let Some(new_max) = next_max_contacts {
        dev.max_contacts = new_max;
    }
    TRUE
}

/// `user32!#2548` (`-noname` `GetPrecisionTouchPadConfiguration`, retail
/// `user32.dll 10.0.26100.712` RVA `0x76bf0`): tail-calls
/// `SystemParametersInfoW(SPI_GETTOUCHPADPARAMETERS, sizeof(TOUCHPAD_PARAMETERS_V1), config, 0)`.
pub unsafe extern "win64" fn get_precision_touchpad_configuration(config: *mut u8) -> BOOL {
    misc::SystemParametersInfoW(
        SPI_GETTOUCHPADPARAMETERS,
        TOUCHPAD_PARAMETERS_V1_SIZE as u32,
        config,
        0,
    )
}

/// `user32!#2549` (`-noname` `SetPrecisionTouchPadConfiguration`, retail
/// `user32.dll 10.0.26100.712` RVA `0x76c10`): tail-calls
/// `SystemParametersInfoW(SPI_SETTOUCHPADPARAMETERS, sizeof(TOUCHPAD_PARAMETERS_V1), config, 3)`.
pub unsafe extern "win64" fn set_precision_touchpad_configuration(config: *mut u8) -> BOOL {
    misc::SystemParametersInfoW(
        SPI_SETTOUCHPADPARAMETERS,
        TOUCHPAD_PARAMETERS_V1_SIZE as u32,
        config,
        SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
    )
}

/// `SystemParametersInfo` handler for `SPI_GETTOUCHPADPARAMETERS` (`0x00AE`,
/// `win32kbase 26100.863` `0x1a9c74..0x1a9da0` -> `_GetPrecisionTouchPadConfiguration`
/// `0xd0b10`).
pub(crate) unsafe fn spi_get_touchpad_parameters(uparam: u32, pv: *mut u8) -> BOOL {
    if (pv as usize) & 3 != 0 {
        return fail(err::ERROR_NOACCESS);
    }
    let mut ver_bytes = [0u8; 4];
    if !read_guest_exact(pv as *const u8, &mut ver_bytes) {
        return fail(err::ERROR_NOACCESS);
    }
    let version = u32::from_le_bytes(ver_bytes);
    let expected = match version {
        0 => TOUCHPAD_PARAMETERS_V0_SIZE as u32,
        1 => TOUCHPAD_PARAMETERS_V1_SIZE as u32,
        _ => return fail(err::ERROR_INVALID_PARAMETER),
    };
    if uparam != expected {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    ensure_registry_loaded();
    let topo = query_guest_topology();
    if version == 0 {
        let encoded = {
            let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
            encode_v0(&st, topo)
        };
        if !write_guest_exact(pv, &encoded) {
            return fail(err::ERROR_NOACCESS);
        }
    } else {
        let encoded = {
            let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
            encode_v1(&st, topo)
        };
        if !write_guest_exact(pv, &encoded) {
            return fail(err::ERROR_NOACCESS);
        }
    }
    TRUE
}

/// `SystemParametersInfo` handler for `SPI_SETTOUCHPADPARAMETERS` (`0x00AF`,
/// `win32kbase 26100.863` `0x1a9b35..0x1a9c73` -> `_SetPrecisionTouchPadConfiguration`
/// `0x1bc178`).
pub(crate) unsafe fn spi_set_touchpad_parameters(uparam: u32, pv: *mut u8, winini: u32) -> BOOL {
    if (pv as usize) & 3 != 0 {
        return fail(err::ERROR_NOACCESS);
    }
    let mut ver_bytes = [0u8; 4];
    if !read_guest_exact(pv as *const u8, &mut ver_bytes) {
        return fail(err::ERROR_NOACCESS);
    }
    let version = u32::from_le_bytes(ver_bytes);
    let expected = match version {
        0 => TOUCHPAD_PARAMETERS_V0_SIZE as u32,
        1 => TOUCHPAD_PARAMETERS_V1_SIZE as u32,
        _ => return fail(err::ERROR_INVALID_PARAMETER),
    };
    if uparam != expected {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    let write = SETTINGS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    ensure_registry_loaded();
    let next_cfg = if version == 0 {
        let mut raw = [0u8; TOUCHPAD_PARAMETERS_V0_SIZE];
        if !read_guest_exact(pv as *const u8, &mut raw) {
            return fail(err::ERROR_NOACCESS);
        }
        if rd_u32_le(&raw, 0) != version {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        apply_v0_to_config(st.config, &raw)
    } else {
        let mut raw = [0u8; TOUCHPAD_PARAMETERS_V1_SIZE];
        if !read_guest_exact(pv as *const u8, &mut raw) {
            return fail(err::ERROR_NOACCESS);
        }
        if rd_u32_le(&raw, 0) != version {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        apply_v1_to_config(st.config, &raw)
    };

    if (winini & SPIF_UPDATEINIFILE) != 0 {
        if let Err(rc) = persist_config_to_registry(next_cfg) {
            return fail(rc);
        }
    }
    let topo = query_guest_topology();
    {
        let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.prune_dead_devices();
        st.config = next_cfg;
        if !st.is_active(topo.external_mouse_present) {
            for dev in st.devices.values_mut() {
                dev.tracker.reset();
                dev.ptp_pointer_session = None;
            }
        }
    }
    drop(write);
    if (winini & SPIF_SENDCHANGE) != 0 {
        broadcast_touchpad_setting_change();
    }
    TRUE
}

// ===========================================================================
// Genuine guest Precision Touchpad device & input processing hooks
// ===========================================================================

/// Registers a newly initialized guest synthetic HID device when its top-level
/// collection is a Precision Touchpad (`page == 0x0D`, `ca_usage == 0x05`).
pub(crate) fn on_input_device_added(
    device_id: usize,
    page: u16,
    ca_usage: u16,
    usages: &[UsageProperties],
    live: Weak<()>,
) {
    if page != HID_PAGE_DIGITIZER
        || ca_usage != HID_USAGE_TOUCH_PAD
        || device_id == 0
        || live.upgrade().is_none()
    {
        return;
    }
    let mut bounds = SurfaceBounds::default();
    let mut max_contacts = MAX_PTP_CONTACTS;
    let mut saw_contact_max = false;
    let mut feedback_supported = false;
    let mut click_force_supported = false;

    for u in usages.iter().take(MAX_DEVICE_USAGES) {
        match (u.page, u.usage) {
            (HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X) if u.logical_maximum > u.logical_minimum => {
                bounds.min_x = u.logical_minimum;
                bounds.max_x = u.logical_maximum;
            }
            (HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y) if u.logical_maximum > u.logical_minimum => {
                bounds.min_y = u.logical_minimum;
                bounds.max_y = u.logical_maximum;
            }
            (HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX) if u.logical_maximum > 0 => {
                max_contacts = (u.logical_maximum as u32).clamp(1, MAX_PTP_CONTACTS);
                saw_contact_max = true;
            }
            (HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT)
                if !saw_contact_max && u.logical_maximum > 0 =>
            {
                max_contacts = (u.logical_maximum as u32).clamp(1, MAX_PTP_CONTACTS);
            }
            (HID_PAGE_HAPTICS, _) => {
                feedback_supported = true;
            }
            (HID_PAGE_DIGITIZER, HID_USAGE_TIP_PRESSURE) => {
                click_force_supported = true;
            }
            _ => {}
        }
    }

    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.prune_dead_devices();
    if st.devices.len() >= MAX_PTP_DEVICES && !st.devices.contains_key(&device_id) {
        return;
    }
    let enabled = st.touchpad_enabled;
    // Touch and pen use IDs starting at 2 in blocks of 256 for up to 65
    // sources. Keep touchpad ranges separate, stable and within 16 bits.
    let Some(cursor) = (0..MAX_PTP_DEVICES as u32)
        .map(|i| 0x8000 + i * MAX_PTP_CONTACTS)
        .find(|id| st.devices.values().all(|d| d.cursor != *id)) else {
        return;
    };
    st.devices.insert(
        device_id,
        GuestPtpDevice {
            live,
            usages: Arc::from(usages),
            cursor,
            // RIMIDEPopulateExtendedPointerDeviceProperties, 26100 +0x1fc674.
            extended: PtpExtendedProperties {
                rcz_width: 50,
                rcz_height: 25,
                ..Default::default()
            },
            max_contacts,
            bounds,
            feedback_supported,
            click_force_supported,
            enabled,
            received_input_report: false,
            tracker: GestureTracker::default(),
            ptp_pointer_session: None,
        },
    );
}

/// Removes a guest synthetic HID Precision Touchpad device on teardown and
/// immediately revokes any downlevel touchpad cache entries bound to it.
pub(crate) fn on_input_device_removed(device_id: usize) {
    if device_id == 0 {
        return;
    }
    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.devices.remove(&device_id);
    st.downlevel_cache
        .retain(|_, entry| entry.device_id != device_id);
    st.prune_dead_devices();
}

/// Records accepted guest keyboard activity for Precision Touchpad Accidental
/// Activation Prevention (`sensitivityLevel` / `AAPThreshold`). Ignores
/// standalone modifier keys (including Ctrl from pinch-zoom).
pub(crate) fn on_guest_key_activity(vk: u16) {
    // Pure modifier keys do not trigger AAP in Windows Precision Touchpad.
    if matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
        return;
    }
    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.last_key_activity = Some(Instant::now());
}

/// Filters a guest trackpad wheel delta against live Precision Touchpad
/// enablement, external-mouse active state, `panEnabled`, and `scrollDirection`.
/// Never modifies host macOS trackpad settings.
pub(crate) fn filter_touchpad_wheel(delta: i16) -> Option<i16> {
    if delta == 0 {
        return None;
    }
    ensure_registry_loaded();
    let topo = query_guest_topology();
    let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if !st.touchpad_enabled || !st.is_active(topo.external_mouse_present) {
        return None;
    }
    if (st.config.settings & V1_SET_PAN_ENABLED) == 0 {
        return None;
    }
    if (st.config.settings & V1_SET_SCROLL_DIRECTION) != 0 {
        Some(delta.saturating_neg())
    } else {
        Some(delta)
    }
}

#[derive(Clone, Copy, Debug)]
enum PtpAction {
    Move { dx: i32, dy: i32 },
    LeftClick,
    RightClick,
    ButtonDown { right: bool },
    ButtonUp { right: bool },
    Wheel { delta: i16, horizontal: bool },
    Zoom { delta: i16 },
}

fn aap_window_ms(sensitivity_level: u32) -> u128 {
    match sensitivity_level {
        0 => 0,   // MOST_SENSITIVE: no delay
        1 => 150, // HIGH_SENSITIVITY
        2 => 300, // MEDIUM_SENSITIVITY (default)
        3 => 500, // LOW_SENSITIVITY
        _ => 800, // LEAST_SENSITIVE
    }
}

fn scale_cursor_delta(delta: i32, cursor_speed: u32) -> i32 {
    if delta == 0 {
        return 0;
    }
    let speed = cursor_speed.clamp(1, 20) as i64;
    let d = delta as i64;
    let num = d * speed;
    let rounded = if num >= 0 {
        (num + 5) / 10
    } else {
        (num - 5) / 10
    };
    let out = if rounded == 0 {
        if delta > 0 { 1 } else { -1 }
    } else {
        rounded
    };
    out.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

fn in_right_click_zone(pt: ContactPoint, bounds: SurfaceBounds, cfg: CanonicalPtpConfig) -> bool {
    if (cfg.settings & V1_SET_RIGHT_CLICK_ZONE) == 0 {
        return false;
    }
    let span_x = (bounds.max_x as i64 - bounds.min_x as i64).max(1);
    let span_y = (bounds.max_y as i64 - bounds.min_y as i64).max(1);
    let rel_x = (pt.x as i64 - bounds.min_x as i64).clamp(0, span_x);
    let rel_y = (pt.y as i64 - bounds.min_y as i64).clamp(0, span_y);
    let x_pct = (rel_x * 100) / span_x;
    let y_pct = (rel_y * 100) / span_y;
    let width_pct = if cfg.right_click_zone_width == 0 {
        50
    } else {
        cfg.right_click_zone_width.min(100) as i64
    };
    let height_pct = if cfg.right_click_zone_height == 0 {
        25
    } else {
        cfg.right_click_zone_height.min(100) as i64
    };
    x_pct >= (100 - width_pct) && y_pct >= (100 - height_pct)
}

fn contact_distance(a: ContactPoint, b: ContactPoint) -> i64 {
    let dx = (a.x as i64 - b.x as i64).abs();
    let dy = (a.y as i64 - b.y as i64).abs();
    dx + dy
}

/// Processes a live guest Precision Touchpad HID frame from
/// `NtUserInjectDeviceInput` (`user32::input::ext::inject_device_input`).
///
/// When the target window is registered via `NtUserRegisterPrecisionTouchpadWindow`,
/// delivers real HID `PT_TOUCHPAD` (`5`) `WM_POINTER*` contacts to that registered
/// target only with no duplicate legacy translation. Otherwise translates contacts
/// into guest mouse/tap/pan/zoom input.
///
/// Returns `true` when raw HID delivery (`WM_INPUT`) should proceed, or `false`
/// when the device is no longer live or the touchpad is disabled
/// (`NtUserEnableTouchPad(FALSE)`) or inactive (`allowActiveWhenMousePresent == 0`
/// with an external mouse present).
pub(crate) unsafe fn on_input_device_report(
    device_id: usize,
    live: &Weak<()>,
    page: u16,
    ca_usage: u16,
    values: &[InputInjectionValue],
) -> bool {
    if page != HID_PAGE_DIGITIZER || ca_usage != HID_USAGE_TOUCH_PAD {
        return true;
    }
    if device_id == 0 || live.upgrade().is_none() {
        return false;
    }

    ensure_registry_loaded();
    let topo = query_guest_topology();
    let parsed = downlevel::parse_ptp_frame_rich(values, MAX_PTP_CONTACTS as usize);
    let mut contacts = parsed.contacts;
    let mut pressures = parsed.pressures;
    let lifted = parsed.lifted;
    let button_opt = parsed.button;

    // Resolve registered precision touchpad target strictly outside PTP_STATE.
    let (latched_info, contact_limit) = {
        let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(dev) = st.devices.get(&device_id).filter(|dev| Weak::ptr_eq(&dev.live, live))
        else {
            return false;
        };
        let session = dev.ptp_pointer_session.as_ref()
            .map(|s| (s.target_hwnd, s.target_window.clone(), s.registration.clone()));
        (session, dev.max_contacts.clamp(1, MAX_PTP_CONTACTS) as usize)
    };
    contacts.truncate(contact_limit);
    pressures.truncate(contact_limit);
    let latched = latched_info.as_ref().and_then(|(hwnd, weak, grant)| {
        downlevel::validate_latched_target(*hwnd, weak, grant)
    });
    let latched_invalidated = latched_info.is_some() && latched.is_none();
    let resolved_target = latched.or_else(|| {
        if contacts.is_empty() { None } else { downlevel::resolve_registered_target(contacts.len()) }
    });

    let cursor_pt = crate::user32::cursor::cursor_pos();
    let keys_state = downlevel::current_key_modifiers();
    let dpi = window::dpi();
    let now_ms = crate::user32::tick_ms();
    let start_qpc = crate::user32::input::PointerFrame::qpc_now();

    enum ReportOutcome {
        TouchpadFrame {
            target_w: Arc<window::Window>,
            target_q: Arc<message::Queue>,
            registration: Weak<()>,
            frame_id: u32,
            samples: Vec<TouchpadContactSample>,
        },
        LegacyActions(Vec<PtpAction>),
    }

    let outcome = {
        let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.prune_dead_devices();
        let enabled = st.touchpad_enabled;
        let active = st.is_active(topo.external_mouse_present);
        let cfg = st.config;
        let aap_active = st.last_key_activity.is_some_and(|t| {
            let win = aap_window_ms(cfg.sensitivity_level);
            win > 0 && t.elapsed().as_millis() < win
        });

        {
            let Some(dev) = st.devices.get_mut(&device_id) else {
                return false;
            };
            if !Weak::ptr_eq(&dev.live, live) || dev.live.upgrade().is_none() {
                st.devices.remove(&device_id);
                return false;
            }
            // Retail `NtUserInjectDeviceInput` (`0x17fedc..0x17fee2`) marks the
            // device as having received input at report entry, before PTP gesture
            // or enablement checks, permanently gating `NtUserSetFeatureReportResponse`.
            dev.received_input_report = true;
            if !enabled
                || !active
                || !dev.enabled
                || !super::prop315::has_required_ptp_usages(&dev.usages)
            {
                dev.tracker.reset();
                dev.ptp_pointer_session = None;
                return false;
            }
            if dev.max_contacts.clamp(1, MAX_PTP_CONTACTS) as usize != contact_limit {
                return false;
            }
        }

        if let Some((target_w, target_q, registration)) = resolved_target {
            if registration.upgrade().is_none() {
                return false;
            }
            let (frame_id, samples) = downlevel::step_touchpad_session_locked(
                &mut st,
                device_id,
                &target_w,
                &registration,
                &contacts,
                &pressures,
                &lifted,
                button_opt,
                cursor_pt,
                dpi,
            );
            ReportOutcome::TouchpadFrame {
                target_w,
                target_q,
                registration,
                frame_id,
                samples,
            }
        } else {
            let Some(dev) = st.devices.get_mut(&device_id) else {
                return false;
            };
            if latched_invalidated || dev.ptp_pointer_session.is_some() {
                dev.ptp_pointer_session = None;
                dev.tracker.reset();
            }
            if latched_invalidated && contacts.is_empty() && button_opt.is_none() {
                ReportOutcome::LegacyActions(Vec::new())
            } else {
                let bounds = dev.bounds;
                let tr = &mut dev.tracker;
                let mut out = Vec::new();

                // 1. Physical clickpad button transitions (never blocked by AAP).
                if let Some(btn_down) = button_opt {
                    if btn_down && !tr.button_down {
                        let is_right = contacts.len() <= 1
                            && contacts
                                .first()
                                .copied()
                                .or_else(|| tr.active_contacts.first().copied())
                                .is_some_and(|pt| in_right_click_zone(pt, bounds, cfg));
                        tr.button_down = true;
                        tr.button_is_right = is_right;
                        tr.button_pressed_in_stroke = true;
                        out.push(PtpAction::ButtonDown { right: is_right });
                    } else if !btn_down && tr.button_down {
                        let was_right = tr.button_is_right;
                        tr.button_down = false;
                        tr.button_is_right = false;
                        out.push(PtpAction::ButtonUp { right: was_right });
                    }
                }

                // 2. Contact lifecycle & gesture synthesis.
                if contacts.is_empty() {
                    if !tr.active_contacts.is_empty() {
                        if !tr.moved && !tr.button_pressed_in_stroke && !tr.aap_suppressed_stroke {
                            if tr.max_contacts_in_stroke == 1
                                && (cfg.settings & V1_SET_TAP_ENABLED) != 0
                            {
                                out.push(PtpAction::LeftClick);
                            } else if tr.max_contacts_in_stroke == 2
                                && (cfg.settings & V1_SET_TWO_FINGER_TAP) != 0
                            {
                                out.push(PtpAction::RightClick);
                            }
                        }
                        tr.active_contacts.clear();
                        tr.stroke_origin.clear();
                        tr.max_contacts_in_stroke = 0;
                        tr.moved = false;
                        tr.button_pressed_in_stroke = false;
                        tr.aap_suppressed_stroke = false;
                    }
                } else {
                    if tr.active_contacts.is_empty() {
                        tr.stroke_origin = contacts.clone();
                        tr.max_contacts_in_stroke = contacts.len();
                        tr.moved = false;
                        tr.aap_suppressed_stroke = aap_active;
                    } else {
                        if contacts.len() > tr.max_contacts_in_stroke {
                            tr.max_contacts_in_stroke = contacts.len();
                            if tr.stroke_origin.len() < contacts.len() {
                                tr.stroke_origin = contacts.clone();
                            }
                        }

                        if contacts.len() == 1 && tr.active_contacts.len() == 1 {
                            let prev = tr.active_contacts[0];
                            let curr = contacts[0];
                            if prev.id == curr.id {
                                let dx = curr.x.saturating_sub(prev.x);
                                let dy = curr.y.saturating_sub(prev.y);
                                if let Some(orig) = tr
                                    .stroke_origin
                                    .iter()
                                    .find(|c| c.id == curr.id)
                                    .or_else(|| tr.stroke_origin.first())
                                {
                                    if curr.x.abs_diff(orig.x).max(curr.y.abs_diff(orig.y)) >= 4 {
                                        tr.moved = true;
                                    }
                                }
                                if (dx != 0 || dy != 0) && !tr.aap_suppressed_stroke {
                                    out.push(PtpAction::Move {
                                        dx: scale_cursor_delta(dx, cfg.cursor_speed),
                                        dy: scale_cursor_delta(dy, cfg.cursor_speed),
                                    });
                                }
                            }
                        } else if contacts.len() == 2 && tr.active_contacts.len() == 2 {
                            let c0 = contacts[0];
                            let c1 = contacts[1];
                            let p0 = tr
                                .active_contacts
                                .iter()
                                .copied()
                                .find(|c| c.id == c0.id)
                                .unwrap_or(tr.active_contacts[0]);
                            let p1 = tr
                                .active_contacts
                                .iter()
                                .copied()
                                .find(|c| c.id == c1.id)
                                .unwrap_or(tr.active_contacts[1]);
                            let d0x = c0.x as i64 - p0.x as i64;
                            let d0y = c0.y as i64 - p0.y as i64;
                            let d1x = c1.x as i64 - p1.x as i64;
                            let d1y = c1.y as i64 - p1.y as i64;
                            let cdx = (d0x + d1x) / 2;
                            let cdy = (d0y + d1y) / 2;
                            let prev_dist = contact_distance(p0, p1);
                            let curr_dist = contact_distance(c0, c1);
                            let dd = curr_dist - prev_dist;
                            let pan_mag = cdx.abs().max(cdy.abs());

                            if dd.abs() >= 20 && dd.abs() > pan_mag.saturating_mul(2) {
                                tr.moved = true;
                                if (cfg.settings & V1_SET_ZOOM_ENABLED) != 0
                                    && !tr.aap_suppressed_stroke
                                {
                                    let delta = if dd > 0 { WHEEL_DELTA } else { -WHEEL_DELTA };
                                    out.push(PtpAction::Zoom { delta });
                                }
                            } else if pan_mag >= 10 {
                                tr.moved = true;
                                if (cfg.settings & V1_SET_PAN_ENABLED) != 0
                                    && !tr.aap_suppressed_stroke
                                {
                                    let reversed = (cfg.settings & V1_SET_SCROLL_DIRECTION) != 0;
                                    let (horizontal, natural_delta) = if cdy.abs() >= cdx.abs() {
                                        (false, if cdy > 0 { -WHEEL_DELTA } else { WHEEL_DELTA })
                                    } else {
                                        (true, if cdx > 0 { WHEEL_DELTA } else { -WHEEL_DELTA })
                                    };
                                    let delta = if reversed {
                                        natural_delta.saturating_neg()
                                    } else {
                                        natural_delta
                                    };
                                    out.push(PtpAction::Wheel { delta, horizontal });
                                }
                            }
                        }
                    }
                    tr.active_contacts = contacts;
                }
                ReportOutcome::LegacyActions(out)
            }
        }
    };

    // Dispatch all output strictly outside `PTP_STATE`, re-checking live
    // device identity and preserving LastError.
    match outcome {
        ReportOutcome::TouchpadFrame {
            target_w,
            target_q,
            registration,
            frame_id,
            samples,
        } => {
            if !samples.is_empty() && live.upgrade().is_some() {
                let saved_err = teb::last_error();
                let published = crate::user32::input::PointerFrame::publish_touchpad_frame(
                    &target_w,
                    &target_q,
                    registration,
                    device_id,
                    live.clone(),
                    frame_id,
                    now_ms,
                    keys_state,
                    start_qpc,
                    &samples,
                );
                teb::set_last_error(saved_err);
                if !published {
                    return false;
                }
            }
            live.upgrade().is_some()
        }
        ReportOutcome::LegacyActions(actions) => {
            let saved_err = teb::last_error();
            for action in actions {
                if live.upgrade().is_none() {
                    teb::set_last_error(saved_err);
                    return false;
                }
                dispatch_ptp_action(action);
            }
            teb::set_last_error(saved_err);
            live.upgrade().is_some()
        }
    }
}

unsafe fn dispatch_touchpad_wheel(delta: i16, horizontal: bool) {
    let data = delta as u16 as u32;
    let _ = input::inject::touchpad_wheel(data, horizontal);
}

unsafe fn dispatch_ptp_action(action: PtpAction) {
    match action {
        PtpAction::Move { dx, dy } => {
            let _ = input::inject::mouse(dx, dy, 0, MOUSEEVENTF_MOVE, 0, 0);
        }
        PtpAction::LeftClick => {
            let _ = input::inject::mouse(0, 0, 0, MOUSEEVENTF_LEFTDOWN, 0, 0);
            let _ = input::inject::mouse(0, 0, 0, MOUSEEVENTF_LEFTUP, 0, 0);
        }
        PtpAction::RightClick => {
            let _ = input::inject::mouse(0, 0, 0, MOUSEEVENTF_RIGHTDOWN, 0, 0);
            let _ = input::inject::mouse(0, 0, 0, MOUSEEVENTF_RIGHTUP, 0, 0);
        }
        PtpAction::ButtonDown { right } => {
            let flag = if right {
                MOUSEEVENTF_RIGHTDOWN
            } else {
                MOUSEEVENTF_LEFTDOWN
            };
            let _ = input::inject::mouse(0, 0, 0, flag, 0, 0);
        }
        PtpAction::ButtonUp { right } => {
            let flag = if right {
                MOUSEEVENTF_RIGHTUP
            } else {
                MOUSEEVENTF_LEFTUP
            };
            let _ = input::inject::mouse(0, 0, 0, flag, 0, 0);
        }
        PtpAction::Wheel { delta, horizontal } => {
            dispatch_touchpad_wheel(delta, horizontal);
        }
        PtpAction::Zoom { delta } => {
            let ctrl_already_down = (input::GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            struct KeyGuard(bool);
            impl Drop for KeyGuard {
                fn drop(&mut self) {
                    if self.0 {
                        let _ = input::inject::keyboard(VK_CONTROL, 0, KEYEVENTF_KEYUP, 0, 0);
                    }
                }
            }
            let pushed_ctrl = if !ctrl_already_down {
                input::inject::keyboard(VK_CONTROL, 0, 0, 0, 0)
            } else {
                false
            };
            let _guard = KeyGuard(pushed_ctrl);
            dispatch_touchpad_wheel(delta, false);
        }
    }
}

#[cfg(test)]
pub(super) fn set_ptp_extended_for_test(handle: usize, props: PtpExtendedProperties) -> bool {
    let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(device) = st.devices.get_mut(&handle) else { return false };
    device.extended = props;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegOverridePredefKey};
    use crate::misc::win32u::{
        NtUserGetPointerDevice, NtUserInitializeInputDeviceInjection, NtUserInjectDeviceInput,
        NtUserRegisterTouchPadCapable, NtUserRemoveInjectionDevice,
    };
    use crate::types::INVALID_HANDLE_VALUE;
    use crate::user32::{
        class, cursor, defproc, register_typed_host_wndproc, wm, ws, LPARAM, LRESULT, MSG, POINT,
        WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

    const KEY_SET_VALUE: u32 = 0x0002;
    const MK_CONTROL: usize = 0x0008;
    const PM_REMOVE: u32 = 0x0001;

    struct PtpResetGuard;

    impl PtpResetGuard {
        fn new() -> Self {
            Self::reset_all();
            Self
        }

        fn reset_all() {
            {
                let mut st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
                *st = PtpState::new();
                st.registry_loaded = true;
            }
            unsafe {
                let saved = teb::last_error();
                for (sub, names) in [
                    (REG_PTP_STATUS_SUBKEY, &["Enabled"][..]),
                    (
                        REG_PTP_SUBKEY,
                        &[
                            "AAPThreshold",
                            "CursorSpeed",
                            "FeedbackIntensity",
                            "ClickForceSensitivity",
                            "LeaveOnWithMouse",
                            "FeedbackEnabled",
                            "TapsEnabled",
                            "TapAndDrag",
                            "TwoFingerTapEnabled",
                            "RightClickZoneEnabled",
                            "HonorMouseAccelSetting",
                            "PanEnabled",
                            "ZoomEnabled",
                            "ScrollDirection",
                            "RightClickZoneWidth",
                            "RightClickZoneHeight",
                        ][..],
                    ),
                ] {
                    let wsub = to_wide_z(sub);
                    let mut hkey: HANDLE = null_mut();
                    if RegOpenKeyExW(HKEY_CURRENT_USER, wsub.as_ptr(), 0, KEY_SET_VALUE, &mut hkey)
                        == 0
                        && !hkey.is_null()
                    {
                        for n in names {
                            let wn = to_wide_z(n);
                            let _ = RegDeleteValueW(hkey, wn.as_ptr());
                        }
                        let _ = RegCloseKey(hkey);
                    }
                }
                teb::set_last_error(saved);
            }
        }
    }

    impl Drop for PtpResetGuard {
        fn drop(&mut self) {
            Self::reset_all();
        }
    }

    fn ptp_usage_props(with_haptics: bool) -> Vec<UsageProperties> {
        let mut v = vec![
            UsageProperties {
                level: 1,
                page: HID_PAGE_GENERIC_DESKTOP,
                usage: HID_USAGE_X,
                logical_minimum: 0,
                logical_maximum: 1000,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1000,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_GENERIC_DESKTOP,
                usage: HID_USAGE_Y,
                logical_minimum: 0,
                logical_maximum: 1000,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1000,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_DIGITIZER,
                usage: HID_USAGE_TIP_SWITCH,
                logical_minimum: 0,
                logical_maximum: 1,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_DIGITIZER,
                usage: HID_USAGE_CONFIDENCE,
                logical_minimum: 0,
                logical_maximum: 1,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_DIGITIZER,
                usage: HID_USAGE_CONTACT_ID,
                logical_minimum: 0,
                logical_maximum: 5,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 5,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_DIGITIZER,
                usage: HID_USAGE_CONTACT_COUNT_MAX,
                logical_minimum: 1,
                logical_maximum: 5,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 1,
                physical_maximum: 5,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_BUTTON,
                usage: HID_USAGE_BUTTON_1,
                logical_minimum: 0,
                logical_maximum: 1,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1,
            },
        ];
        if with_haptics {
            v.push(UsageProperties {
                level: 1,
                page: HID_PAGE_HAPTICS,
                usage: 0x01,
                logical_minimum: 0,
                logical_maximum: 100,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 100,
            });
            v.push(UsageProperties {
                level: 1,
                page: HID_PAGE_DIGITIZER,
                usage: HID_USAGE_TIP_PRESSURE,
                logical_minimum: 0,
                logical_maximum: 100,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 100,
            });
        }
        v
    }

    fn val(page: u16, usage: u16, value: i32, index: u16) -> InputInjectionValue {
        InputInjectionValue {
            page,
            usage,
            value,
            index,
        }
    }

    unsafe fn make_window(name: &str, x: i32, y: i32, w: i32, h: i32, wndproc: usize) -> (HWND, Vec<u16>) {
        let cls = to_wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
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

    unsafe fn drain_messages(hwnd: HWND) -> Vec<MSG> {
        let mut out = Vec::new();
        let mut msg = std::mem::zeroed::<MSG>();
        while message::PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != FALSE {
            assert!(out.len() < 4096, "touchpad message drain did not settle");
            if msg.message == wm::PAINT {
                message::DispatchMessageW(&msg);
            }
            out.push(msg);
        }
        out
    }

    #[test]
    fn exports_and_private_ordinals_match_retail_contract() {
        let en = crate::lookup("win32u.dll", "NtUserEnableTouchPad")
            .expect("win32u!NtUserEnableTouchPad");
        let _get = crate::lookup("win32u.dll", "NtUserGetPrecisionTouchPadConfiguration")
            .expect("win32u!NtUserGetPrecisionTouchPadConfiguration");
        let _set = crate::lookup("win32u.dll", "NtUserSetPrecisionTouchPadConfiguration")
            .expect("win32u!NtUserSetPrecisionTouchPadConfiguration");
        let feat = crate::lookup("win32u.dll", "NtUserSetFeatureReportResponse")
            .expect("win32u!NtUserSetFeatureReportResponse");
        let feat_fn: unsafe extern "win64" fn(HANDLE, *const u8, u32) -> BOOL =
            NtUserSetFeatureReportResponse;
        assert_eq!(feat, feat_fn as *const ());
        assert_eq!(crate::lookup("user32.dll", "SetFeatureReportResponse"), Some(feat));

        assert_eq!(crate::lookup_ordinal("user32.dll", 2544), Some(en));
        assert!(crate::lookup_ordinal("user32.dll", 2548).is_some());
        assert!(crate::lookup_ordinal("user32.dll", 2549).is_some());

        for name in [
            "EnableTouchPad",
            "GetPrecisionTouchPadConfiguration",
            "SetPrecisionTouchPadConfiguration",
            "#2544",
            "#2548",
            "#2549",
        ] {
            assert!(
                crate::lookup("user32.dll", name).is_none(),
                "private ordinal must stay -noname: {name}"
            );
        }
    }

    #[test]
    fn validation_alignment_versions_and_v0_v1_roundtrip() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = PtpResetGuard::new();

        unsafe {
            // Null & misaligned pointers -> ERROR_NOACCESS (998).
            assert_eq!(NtUserGetPrecisionTouchPadConfiguration(null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(NtUserSetPrecisionTouchPadConfiguration(null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(get_precision_touchpad_configuration(null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(set_precision_touchpad_configuration(null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            let mut unaligned = [0xA5u8; TOUCHPAD_PARAMETERS_V1_SIZE + 8];
            let p_unaligned = unaligned.as_mut_ptr().add(1);
            assert_eq!(NtUserGetPrecisionTouchPadConfiguration(p_unaligned), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(NtUserSetPrecisionTouchPadConfiguration(p_unaligned), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(get_precision_touchpad_configuration(p_unaligned), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(set_precision_touchpad_configuration(p_unaligned), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert!(unaligned.iter().all(|&b| b == 0xA5));

            // Non-zero version on V0 NtUser* syscalls -> ERROR_CALL_NOT_IMPLEMENTED (120).
            let mut v0_words = [0u32; TOUCHPAD_PARAMETERS_V0_SIZE / 4];
            v0_words[0] = 1;
            assert_eq!(
                NtUserGetPrecisionTouchPadConfiguration(v0_words.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(
                NtUserSetPrecisionTouchPadConfiguration(v0_words.as_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_CALL_NOT_IMPLEMENTED);

            // Wrong uiParam or version on SPI_GET/SET -> ERROR_INVALID_PARAMETER (87).
            let mut v1_words = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            v1_words[0] = 1;
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_GETTOUCHPADPARAMETERS,
                    TOUCHPAD_PARAMETERS_V0_SIZE as u32,
                    v1_words.as_mut_ptr().cast(),
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            v1_words[0] = 2;
            assert_eq!(
                get_precision_touchpad_configuration(v1_words.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // V1 get defaults via #2548, preserving LastError.
            v1_words = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            v1_words[0] = 1;
            teb::set_last_error(0x2980_0001);
            assert_eq!(
                get_precision_touchpad_configuration(v1_words.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2980_0001);
            assert_eq!(v1_words[0], 1);
            assert_eq!(v1_words[4], V1_SET_DEFAULT);
            assert_eq!(v1_words[5], 2);
            assert_eq!(v1_words[6], 10);
            assert_eq!(v1_words[7], 50);
            assert_eq!(v1_words[8], 50);

            // Mutate via V1 #2549 and observe via V0 NtUserGetPrecisionTouchPadConfiguration
            // AND guest registry HKCU\...\PrecisionTouchPad.
            let mut set_v1 = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            set_v1[0] = 1;
            set_v1[4] = V1_SET_TAP_ENABLED | V1_SET_PAN_ENABLED | V1_SET_SCROLL_DIRECTION;
            set_v1[5] = 1; // HIGH_SENSITIVITY
            set_v1[6] = 18; // cursorSpeed
            set_v1[7] = 75; // feedbackIntensity
            set_v1[8] = 80; // clickForceSensitivity
            set_v1[9] = 40; // rightClickZoneWidth
            set_v1[10] = 30; // rightClickZoneHeight
            teb::set_last_error(0x2980_0002);
            assert_eq!(
                set_precision_touchpad_configuration(set_v1.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2980_0002);

            assert_eq!(
                advapi32::registry_dword(false, REG_PTP_SUBKEY, "CursorSpeed").unwrap(),
                Some(18)
            );
            assert_eq!(
                advapi32::registry_dword(false, REG_PTP_SUBKEY, "ScrollDirection").unwrap(),
                Some(1)
            );
            assert_eq!(
                advapi32::registry_dword(false, REG_PTP_SUBKEY, "LeaveOnWithMouse").unwrap(),
                Some(0)
            );

            // Cross-check through V0 syscall: allowActiveWhenMousePresent=0 + external mouse =>
            // touchpadActive bit must be 0.
            let mut got_v0 = [0u32; TOUCHPAD_PARAMETERS_V0_SIZE / 4];
            got_v0[0] = 0;
            assert_eq!(
                NtUserGetPrecisionTouchPadConfiguration(got_v0.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(got_v0[2], 1); // sensitivityLevel
            assert_eq!(got_v0[4], 18); // cursorSpeed
            assert_ne!(got_v0[3] & V0_F0_TOUCHPAD_ENABLED, 0);
            assert_ne!(got_v0[3] & V0_F0_SCROLL_DIRECTION, 0);
            assert_ne!(got_v0[3] & V0_F0_TAP_ENABLED, 0);
            assert_ne!(got_v0[3] & V0_F0_PAN_ENABLED, 0);
            assert_eq!(got_v0[3] & V0_F0_ZOOM_ENABLED, 0);
            assert_eq!(got_v0[5] & V0_F1_ALLOW_WITH_MOUSE, 0);
            assert_ne!(got_v0[5] & V0_F1_EXTERNAL_MOUSE_PRESENT, 0);
            assert_eq!(got_v0[5] & V0_F1_TOUCHPAD_ACTIVE, 0);
            assert_eq!((got_v0[5] >> 8) & 0xFF, 75);
            assert_eq!((got_v0[5] >> 16) & 0xFF, 80);

            // Out-of-range fields on Set preserve prior valid values (retail `_SetPrecisionTouchPadConfiguration`).
            let mut bad_range = set_v1;
            bad_range[5] = 99; // > 4
            bad_range[6] = 0; // not in 1..=20
            bad_range[7] = 101; // > 100
            bad_range[8] = 200; // > 100
            bad_range[9] = 150; // > 100
            bad_range[10] = 150; // > 100
            assert_eq!(
                set_precision_touchpad_configuration(bad_range.as_mut_ptr().cast()),
                TRUE
            );
            let mut check_v1 = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            check_v1[0] = 1;
            assert_eq!(
                get_precision_touchpad_configuration(check_v1.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(
                (check_v1[5], check_v1[6], check_v1[7], check_v1[8], check_v1[9], check_v1[10]),
                (1, 18, 75, 80, 40, 30)
            );

            // PAGE_READONLY output buffer -> ERROR_NOACCESS (998) on both V0 and V1 getters.
            let page = memory::VirtualAlloc(null_mut(), 4096, 0x3000, 0x04);
            assert!(!page.is_null());
            let p_u32 = page.cast::<u32>();
            p_u32.write_unaligned(0);
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(page, 4096, 0x02, &mut old_prot), TRUE);
            assert_eq!(NtUserGetPrecisionTouchPadConfiguration(page.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(memory::VirtualProtect(page, 4096, 0x04, &mut old_prot), TRUE);
            p_u32.write_unaligned(1);
            assert_eq!(memory::VirtualProtect(page, 4096, 0x02, &mut old_prot), TRUE);
            assert_eq!(get_precision_touchpad_configuration(page.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(memory::VirtualFree(page, 0, 0x8000), TRUE);

            // NtUserEnableTouchPad(FALSE) persists Status\Enabled=0 and flips status bit.
            teb::set_last_error(0x2980_0003);
            assert_eq!(NtUserEnableTouchPad(FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x2980_0003);
            assert_eq!(
                advapi32::registry_dword(false, REG_PTP_STATUS_SUBKEY, "Enabled").unwrap(),
                Some(0)
            );
            assert_eq!(
                get_precision_touchpad_configuration(check_v1.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(check_v1[3] & V1_STATUS_TOUCHPAD_ENABLED, 0);
            assert_eq!(NtUserEnableTouchPad(TRUE), TRUE);
            assert_eq!(
                advapi32::registry_dword(false, REG_PTP_STATUS_SUBKEY, "Enabled").unwrap(),
                Some(1)
            );
        }
    }

    #[test]
    fn guest_ptp_device_lifecycle_and_input_gestures() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = PtpResetGuard::new();

        unsafe {
            let (hwnd, cls) = make_window("ptp298_input_wnd", 40, 40, 400, 300, WNDPROC_HANDLE_DEF_WINDOW_W);
            let _ = input::SetFocus(hwnd);
            let _ = cursor::SetCursorPos(120, 120);
            let _ = drain_messages(hwnd);

            // Before attaching a guest PTP device, touchpadPresent == 0.
            let mut v1 = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            v1[0] = 1;
            assert_eq!(get_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            assert_eq!(v1[3] & V1_STATUS_TOUCHPAD_PRESENT, 0);
            assert_eq!(v1[1], 0);

            // Attach a genuine guest synthetic HID Precision Touchpad (0x0D/0x05) with haptics & force.
            let props = ptp_usage_props(true);
            let mut hdev: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeInputDeviceInjection(
                    HID_PAGE_DIGITIZER,
                    HID_USAGE_TOUCH_PAD,
                    props.as_ptr().cast(),
                    props.len() as u32,
                    null_mut(),
                    3,
                    &mut hdev,
                ),
                TRUE
            );
            assert!(!hdev.is_null());

            v1 = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            v1[0] = 1;
            assert_eq!(get_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            assert_ne!(v1[3] & V1_STATUS_TOUCHPAD_PRESENT, 0);
            assert_ne!(v1[3] & V1_STATUS_FEEDBACK_SUPPORTED, 0);
            assert_ne!(v1[3] & V1_STATUS_CLICK_FORCE_SUPPORTED, 0);
            assert_eq!(v1[1], 5);

            // 1. Cursor speed scaling: speed 10 -> +20px; speed 20 -> +40px.
            let f_down = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 1, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 200, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 200, 0),
            ];
            let f_move = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 1, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 220, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 200, 0),
            ];
            let f_up = [val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 0, 0)];
            assert_eq!(NtUserInjectDeviceInput(hdev, f_down.as_ptr().cast(), f_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_move.as_ptr().cast(), f_move.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            let mut pt = POINT { x: 0, y: 0 };
            assert_eq!(cursor::GetCursorPos(&mut pt), TRUE);
            assert_eq!(pt.x, 140);

            v1[6] = 20; // double cursor speed
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_down.as_ptr().cast(), f_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_move.as_ptr().cast(), f_move.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            assert_eq!(cursor::GetCursorPos(&mut pt), TRUE);
            assert_eq!(pt.x, 180);

            // 2. NtUserEnableTouchPad(FALSE) genuinely suppresses cursor movement.
            assert_eq!(NtUserEnableTouchPad(FALSE), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_down.as_ptr().cast(), f_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_move.as_ptr().cast(), f_move.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            assert_eq!(cursor::GetCursorPos(&mut pt), TRUE);
            assert_eq!(pt.x, 180);
            assert_eq!(NtUserEnableTouchPad(TRUE), TRUE);

            // 3. 1-finger tap gated by tapEnabled; 2-finger tap gated by twoFingerTapEnabled.
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_down.as_ptr().cast(), f_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            let msgs = drain_messages(hwnd);
            assert!(msgs.iter().any(|m| m.message == wm::LBUTTONDOWN));
            assert!(msgs.iter().any(|m| m.message == wm::LBUTTONUP));

            v1[4] &= !V1_SET_TAP_ENABLED;
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_down.as_ptr().cast(), f_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            let msgs = drain_messages(hwnd);
            assert!(!msgs.iter().any(|m| m.message == wm::LBUTTONDOWN));

            // 4. 2-finger pan direction flip & zoom (Ctrl + WM_MOUSEWHEEL).
            let pan_start = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 400, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 1),
            ];
            let pan_down = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 340, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 400, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 340, 1),
            ];
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_start.as_ptr().cast(), pan_start.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_down.as_ptr().cast(), pan_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            let w0 = drain_messages(hwnd)
                .into_iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("natural pan wheel");
            assert_eq!(((w0.wparam >> 16) as u16) as i16, -WHEEL_DELTA);

            v1[4] |= V1_SET_SCROLL_DIRECTION;
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_start.as_ptr().cast(), pan_start.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_down.as_ptr().cast(), pan_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            let w1 = drain_messages(hwnd)
                .into_iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("reversed pan wheel");
            assert_eq!(((w1.wparam >> 16) as u16) as i16, WHEEL_DELTA);

            // Spread zoom -> Ctrl + WM_MOUSEWHEEL (+120).
            let zoom_spread = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 240, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 460, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 1),
            ];
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_start.as_ptr().cast(), pan_start.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, zoom_spread.as_ptr().cast(), zoom_spread.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            let wz = drain_messages(hwnd)
                .into_iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("zoom wheel");
            assert_ne!(wz.wparam & MK_CONTROL, 0);
            assert_eq!(((wz.wparam >> 16) as u16) as i16, WHEEL_DELTA);

            // 5. Physical clickpad right-click zone toggle.
            let rc_press = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 900, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 900, 0),
                val(HID_PAGE_BUTTON, HID_USAGE_BUTTON_1, 1, 0),
            ];
            let rc_rel = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 0, 0),
                val(HID_PAGE_BUTTON, HID_USAGE_BUTTON_1, 0, 0),
            ];
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, rc_press.as_ptr().cast(), rc_press.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, rc_rel.as_ptr().cast(), rc_rel.len() as u32), TRUE);
            let rmsgs = drain_messages(hwnd);
            assert!(rmsgs.iter().any(|m| m.message == wm::RBUTTONDOWN));

            v1[4] &= !V1_SET_RIGHT_CLICK_ZONE;
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, rc_press.as_ptr().cast(), rc_press.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, rc_rel.as_ptr().cast(), rc_rel.len() as u32), TRUE);
            let lmsgs = drain_messages(hwnd);
            assert!(lmsgs.iter().any(|m| m.message == wm::LBUTTONDOWN));
            assert!(!lmsgs.iter().any(|m| m.message == wm::RBUTTONDOWN));

            // 6. 2-finger tap gated by twoFingerTapEnabled.
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_start.as_ptr().cast(), pan_start.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            assert!(drain_messages(hwnd).iter().any(|m| m.message == wm::RBUTTONDOWN));

            v1[4] &= !V1_SET_TWO_FINGER_TAP;
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_start.as_ptr().cast(), pan_start.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            assert!(!drain_messages(hwnd).iter().any(|m| m.message == wm::RBUTTONDOWN));

            // 7. panEnabled=0 and zoomEnabled=0 suppress pan/zoom wheel output; filter_touchpad_wheel matches.
            assert_eq!(filter_touchpad_wheel(120), Some(-120));
            v1[4] &= !(V1_SET_PAN_ENABLED | V1_SET_ZOOM_ENABLED);
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            assert_eq!(filter_touchpad_wheel(120), None);
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_start.as_ptr().cast(), pan_start.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_down.as_ptr().cast(), pan_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_start.as_ptr().cast(), pan_start.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, zoom_spread.as_ptr().cast(), zoom_spread.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            assert!(!drain_messages(hwnd).iter().any(|m| m.message == wm::MOUSEWHEEL));

            // 8. allowActiveWhenMousePresent=0 suppresses touchpad while guest external mouse exists.
            v1[4] = V1_SET_TAP_ENABLED | V1_SET_PAN_ENABLED; // allowActiveWhenMousePresent = 0
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            assert_eq!(filter_touchpad_wheel(120), None);
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_down.as_ptr().cast(), f_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            assert!(!drain_messages(hwnd).iter().any(|m| m.message == wm::LBUTTONDOWN));

            // 9. Keyboard AAP: sensitivityLevel=2 suppresses immediate tap; sensitivityLevel=0 allows it.
            v1[4] = V1_SET_DEFAULT;
            v1[5] = 2;
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            on_guest_key_activity(b'A' as u16);
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_down.as_ptr().cast(), f_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            assert!(!drain_messages(hwnd).iter().any(|m| m.message == wm::LBUTTONDOWN));

            v1[5] = 0; // MOST_SENSITIVE (0 ms delay)
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            on_guest_key_activity(b'A' as u16);
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_down.as_ptr().cast(), f_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            assert!(drain_messages(hwnd).iter().any(|m| m.message == wm::LBUTTONDOWN));

            // 10. Remove guest PTP device -> touchpadPresent returns to 0.
            assert_eq!(NtUserRemoveInjectionDevice(hdev), TRUE);
            v1 = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            v1[0] = 1;
            assert_eq!(get_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            assert_eq!(v1[3] & V1_STATUS_TOUCHPAD_PRESENT, 0);
            assert_eq!(v1[1], 0);

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn setting_change_broadcast_revalidates_destroyed_windows_and_allows_reentry() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = PtpResetGuard::new();

        static WND_A: AtomicUsize = AtomicUsize::new(0);
        static WND_B: AtomicUsize = AtomicUsize::new(0);
        static REENTRY_DONE: AtomicBool = AtomicBool::new(false);
        static CALLBACK_COUNT: AtomicU32 = AtomicU32::new(0);
        static DESTROYED_SIBLING: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "win64" fn revalidating_proc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == WM_SETTINGCHANGE && wp == SPI_SETTOUCHPADPARAMETERS as WPARAM {
                let n = CALLBACK_COUNT.fetch_add(1, Ordering::AcqRel);
                let me = hwnd as usize;
                let a = WND_A.load(Ordering::Acquire);
                let b = WND_B.load(Ordering::Acquire);
                let other = if me == a { b } else { a };
                if n == 0 && other != 0 && window::exists(other) {
                    DESTROYED_SIBLING.store(other, Ordering::Release);
                    let _ = window::DestroyWindow(other as HWND);
                }
                if !REENTRY_DONE.swap(true, Ordering::AcqRel) {
                    let mut cfg = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
                    cfg[0] = 1;
                    assert_eq!(get_precision_touchpad_configuration(cfg.as_mut_ptr().cast()), TRUE);
                    cfg[6] = 15;
                    assert_eq!(set_precision_touchpad_configuration(cfg.as_mut_ptr().cast()), TRUE);
                }
                return 0;
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            CALLBACK_COUNT.store(0, Ordering::Release);
            REENTRY_DONE.store(false, Ordering::Release);
            DESTROYED_SIBLING.store(0, Ordering::Release);

            let p_proc = register_typed_host_wndproc(revalidating_proc);
            let (w1, c1) = make_window("ptp298_cb_a", 10, 10, 60, 60, p_proc);
            let (w2, c2) = make_window("ptp298_cb_b", 80, 10, 60, 60, p_proc);
            WND_A.store(w1 as usize, Ordering::Release);
            WND_B.store(w2 as usize, Ordering::Release);

            let mut cfg = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            cfg[0] = 1;
            cfg[4] = V1_SET_DEFAULT;
            cfg[5] = 2;
            cfg[6] = 12;
            cfg[7] = 50;
            cfg[8] = 50;
            assert_eq!(set_precision_touchpad_configuration(cfg.as_mut_ptr().cast()), TRUE);

            // First window destroyed its sibling during broadcast; re-entrant set ran once on
            // the surviving window; the destroyed sibling must NEVER have been called.
            let destroyed = DESTROYED_SIBLING.load(Ordering::Acquire);
            assert_ne!(destroyed, 0);
            assert!(!window::exists(destroyed));
            assert!(REENTRY_DONE.load(Ordering::Acquire));
            assert_eq!(CALLBACK_COUNT.load(Ordering::Acquire), 2);

            let mut got = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            got[0] = 1;
            assert_eq!(get_precision_touchpad_configuration(got.as_mut_ptr().cast()), TRUE);
            assert_eq!(got[6], 15);

            if window::exists(w1 as usize) {
                assert_eq!(window::DestroyWindow(w1), TRUE);
            }
            if window::exists(w2 as usize) {
                assert_eq!(window::DestroyWindow(w2), TRUE);
            }
            let _ = class::UnregisterClassW(c1.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(c2.as_ptr(), null_mut());
        }
    }

    #[test]
    fn live_identity_and_bounded_contact_state() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = PtpResetGuard::new();

        unsafe {
            let props = ptp_usage_props(false);
            let live = Arc::new(());
            let weak = Arc::downgrade(&live);
            let dev_id = 0x5b00_f000usize;
            on_input_device_added(dev_id, HID_PAGE_DIGITIZER, HID_USAGE_TOUCH_PAD, &props, weak.clone());

            // Injecting 10 simultaneous contacts must remain bounded to MAX_PTP_CONTACTS (5).
            let mut many = Vec::new();
            for i in 0u16..10 {
                many.push(val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, i));
                many.push(val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 100 + i as i32 * 10, i));
                many.push(val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 100, i));
            }
            assert!(on_input_device_report(
                dev_id,
                &weak,
                HID_PAGE_DIGITIZER,
                HID_USAGE_TOUCH_PAD,
                &many,
            ));
            {
                let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let dev = st.devices.get(&dev_id).expect("live ptp device");
                assert!(dev.tracker.active_contacts.len() <= MAX_PTP_CONTACTS as usize);
                assert!(dev.tracker.stroke_origin.len() <= MAX_PTP_CONTACTS as usize);
            }

            // Dropping the live identity token must immediately reject reports and prune topology.
            drop(live);
            assert!(!on_input_device_report(
                dev_id,
                &weak,
                HID_PAGE_DIGITIZER,
                HID_USAGE_TOUCH_PAD,
                &many,
            ));
            let mut v1 = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            v1[0] = 1;
            assert_eq!(get_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            assert_eq!(v1[3] & V1_STATUS_TOUCHPAD_PRESENT, 0);
            assert_eq!(v1[1], 0);
        }
    }

    #[test]
    fn guest_registry_errors_fail_atomically_without_mutating_state() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = PtpResetGuard::new();

        const REG_OPTION_VOLATILE: u32 = 1;
        const ERROR_CHILD_MUST_BE_VOLATILE: u32 = 1021;

        struct HkcuRestore {
            hvol: HANDLE,
            sub: Vec<u16>,
        }
        impl Drop for HkcuRestore {
            fn drop(&mut self) {
                unsafe {
                    let _ = RegOverridePredefKey(HKEY_CURRENT_USER, null_mut());
                    if !self.hvol.is_null() {
                        let _ = RegCloseKey(self.hvol);
                    }
                    let _ = RegDeleteKeyW(HKEY_CURRENT_USER, self.sub.as_ptr());
                }
            }
        }

        unsafe {
            let sub = to_wide_z("Software\\Ptp298VolatileErrTest");
            let mut hvol: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    REG_OPTION_VOLATILE,
                    KEY_WRITE,
                    null_mut(),
                    &mut hvol,
                    null_mut(),
                ),
                0
            );
            assert!(!hvol.is_null());
            let _restore = HkcuRestore { hvol, sub };
            assert_eq!(RegOverridePredefKey(HKEY_CURRENT_USER, hvol), 0);

            // NtUserEnableTouchPad must propagate registry error without flipping in-memory state.
            assert_eq!(NtUserEnableTouchPad(FALSE), FALSE);
            assert_eq!(teb::last_error(), ERROR_CHILD_MUST_BE_VOLATILE);
            let mut v1 = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            v1[0] = 1;
            assert_eq!(get_precision_touchpad_configuration(v1.as_mut_ptr().cast()), TRUE);
            assert_ne!(v1[3] & V1_STATUS_TOUCHPAD_ENABLED, 0);
            assert_eq!(v1[6], 10);

            // #2549 (SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) must fail without mutating cursorSpeed.
            v1[6] = 17;
            assert_eq!(set_precision_touchpad_configuration(v1.as_mut_ptr().cast()), FALSE);
            assert_eq!(teb::last_error(), ERROR_CHILD_MUST_BE_VOLATILE);
            let mut check = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            check[0] = 1;
            assert_eq!(get_precision_touchpad_configuration(check.as_mut_ptr().cast()), TRUE);
            assert_eq!(check[6], 10);

            // NtUserSetPrecisionTouchPadConfiguration (V0) also persists and must fail atomically.
            let mut v0 = [0u32; TOUCHPAD_PARAMETERS_V0_SIZE / 4];
            v0[0] = 0;
            v0[4] = 19;
            assert_eq!(NtUserSetPrecisionTouchPadConfiguration(v0.as_ptr().cast()), FALSE);
            assert_eq!(teb::last_error(), ERROR_CHILD_MUST_BE_VOLATILE);
            check = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            check[0] = 1;
            assert_eq!(get_precision_touchpad_configuration(check.as_mut_ptr().cast()), TRUE);
            assert_eq!(check[6], 10);

            // SPI_SETTOUCHPADPARAMETERS without SPIF_UPDATEINIFILE updates in-memory state cleanly.
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_SETTOUCHPADPARAMETERS,
                    TOUCHPAD_PARAMETERS_V1_SIZE as u32,
                    v1.as_mut_ptr().cast(),
                    0,
                ),
                TRUE
            );
            check = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            check[0] = 1;
            assert_eq!(get_precision_touchpad_configuration(check.as_mut_ptr().cast()), TRUE);
            assert_eq!(check[6], 17);
        }
    }

    #[test]
    fn synthetic_touchpad_respects_ll_hooks_and_does_not_spoof_regular_wheel_provenance() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = PtpResetGuard::new();

        const IMDT_MOUSE: u32 = 2;
        const IMDT_TOUCHPAD: u32 = 16;
        const IMO_INJECTED: u32 = 2;

        static SUPPRESS_ALL: AtomicBool = AtomicBool::new(false);
        static INJECT_REGULAR_WHEEL_ONCE: AtomicBool = AtomicBool::new(false);
        static SEEN_SOURCES: Mutex<Vec<(i16, [u32; 2])>> = Mutex::new(Vec::new());

        unsafe extern "win64" fn mouse_ll_hook(code: i32, wp: usize, lp: isize) -> isize {
            if code >= 0 && wp == wm::MOUSEWHEEL as usize {
                if INJECT_REGULAR_WHEEL_ONCE.swap(false, Ordering::AcqRel) {
                    let _ = input::inject::mouse(0, 0, 240u16 as u32, 0x0800, 0, 0);
                }
                if SUPPRESS_ALL.load(Ordering::Acquire) {
                    return 1;
                }
            }
            let _ = lp;
            0
        }

        unsafe extern "win64" fn wheel_wndproc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == wm::MOUSEWHEEL {
                let mut src = [0u32; 2];
                if message::GetCurrentInputMessageSource(src.as_mut_ptr()) == TRUE {
                    let delta = ((wp >> 16) as u16) as i16;
                    SEEN_SOURCES.lock().unwrap().push((delta, src));
                }
                return 0;
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            SEEN_SOURCES.lock().unwrap().clear();
            SUPPRESS_ALL.store(false, Ordering::Release);
            INJECT_REGULAR_WHEEL_ONCE.store(true, Ordering::Release);

            let p_wnd = register_typed_host_wndproc(wheel_wndproc);
            let (hwnd, cls) = make_window("ptp298_hook_wnd", 40, 40, 200, 200, p_wnd);
            let _ = input::SetFocus(hwnd);
            assert_eq!(NtUserRegisterTouchPadCapable(TRUE), TRUE);

            let p_hook = mouse_ll_hook as *const () as usize;
            crate::register_native_va(p_hook as u64, p_hook);
            let hhook = misc::SetWindowsHookExW(misc::WH_MOUSE_LL, p_hook, null_mut(), 0);
            assert_ne!(hhook, 0);

            let props = ptp_usage_props(false);
            let mut hdev: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeInputDeviceInjection(
                    HID_PAGE_DIGITIZER,
                    HID_USAGE_TOUCH_PAD,
                    props.as_ptr().cast(),
                    props.len() as u32,
                    null_mut(),
                    3,
                    &mut hdev,
                ),
                TRUE
            );

            let pan_start = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 400, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 1),
            ];
            let pan_down = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 340, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 400, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 340, 1),
            ];
            let f_up = [val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 0, 0)];

            assert_eq!(NtUserInjectDeviceInput(hdev, pan_start.as_ptr().cast(), pan_start.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_down.as_ptr().cast(), pan_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            let mut msg = std::mem::zeroed::<MSG>();
            while message::PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != FALSE {
                message::DispatchMessageW(&msg);
            }
            {
                let seen = SEEN_SOURCES.lock().unwrap();
                assert!(
                    seen.iter().any(|&(d, s)| d == -WHEEL_DELTA && s == [IMDT_TOUCHPAD, IMO_INJECTED]),
                    "expected synthetic touchpad wheel provenance, got {seen:?}"
                );
                assert!(
                    seen.iter().any(|&(d, s)| d == 240 && s == [IMDT_MOUSE, IMO_INJECTED]),
                    "regular wheel inside WH_MOUSE_LL must stay IMDT_MOUSE, got {seen:?}"
                );
            }

            // WH_MOUSE_LL returning non-zero must suppress synthetic touchpad wheel.
            SEEN_SOURCES.lock().unwrap().clear();
            SUPPRESS_ALL.store(true, Ordering::Release);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_start.as_ptr().cast(), pan_start.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, pan_down.as_ptr().cast(), pan_down.len() as u32), TRUE);
            assert_eq!(NtUserInjectDeviceInput(hdev, f_up.as_ptr().cast(), f_up.len() as u32), TRUE);
            while message::PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != FALSE {
                message::DispatchMessageW(&msg);
            }
            assert!(SEEN_SOURCES.lock().unwrap().is_empty());

            assert_eq!(misc::UnhookWindowsHookEx(hhook), TRUE);
            assert_eq!(NtUserRemoveInjectionDevice(hdev), TRUE);
            assert_eq!(NtUserRegisterTouchPadCapable(FALSE), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn feature_report_response_updates_contact_max_across_pointer_device_spi_and_processing() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = PtpResetGuard::new();

        const POINTER_DEVICE_INFO_SIZE: usize = 1080;
        const POINTER_DEVICE_TYPE_TOUCH_PAD: u32 = 4;
        const HID_USAGE_BUTTON_2: u16 = 0x02;
        const HID_USAGE_BUTTON_3: u16 = 0x03;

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

        unsafe fn query_device_contacts(hdev: HANDLE) -> u16 {
            let mut single = [0u8; POINTER_DEVICE_INFO_SIZE];
            assert_eq!(NtUserGetPointerDevice(hdev, single.as_mut_ptr()), TRUE);
            assert_eq!(rd_u32_le(&single, 16), POINTER_DEVICE_TYPE_TOUCH_PAD);
            let single_contacts = u16::from_le_bytes([single[36], single[37]]);

            let mut count = 0u32;
            assert_eq!(input::GetPointerDevices(&mut count, null_mut()), TRUE);
            assert!(count >= 1);
            let mut list = vec![0u8; count as usize * POINTER_DEVICE_INFO_SIZE];
            assert_eq!(input::GetPointerDevices(&mut count, list.as_mut_ptr()), TRUE);
            let mut found = None;
            for i in 0..count as usize {
                let off = i * POINTER_DEVICE_INFO_SIZE;
                let h = usize::from_le_bytes([
                    list[off + 8],
                    list[off + 9],
                    list[off + 10],
                    list[off + 11],
                    list[off + 12],
                    list[off + 13],
                    list[off + 14],
                    list[off + 15],
                ]);
                if h == hdev as usize {
                    assert_eq!(rd_u32_le(&list, off + 16), POINTER_DEVICE_TYPE_TOUCH_PAD);
                    found = Some(u16::from_le_bytes([list[off + 36], list[off + 37]]));
                    break;
                }
            }
            assert_eq!(found, Some(single_contacts));
            single_contacts
        }

        unsafe fn query_spi_contacts() -> (u32, bool) {
            let mut v1 = [0u32; TOUCHPAD_PARAMETERS_V1_SIZE / 4];
            v1[0] = 1;
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_GETTOUCHPADPARAMETERS,
                    TOUCHPAD_PARAMETERS_V1_SIZE as u32,
                    v1.as_mut_ptr().cast(),
                    0,
                ),
                TRUE
            );
            let mut v0 = [0u32; TOUCHPAD_PARAMETERS_V0_SIZE / 4];
            v0[0] = 0;
            assert_eq!(
                NtUserGetPrecisionTouchPadConfiguration(v0.as_mut_ptr().cast()),
                TRUE
            );
            (v1[1], (v0[5] & V0_F1_FOUR_PLUS_CONTACTS) != 0)
        }

        unsafe {
            let (hwnd, cls) = make_window(
                "ptp298_feat_wnd",
                40,
                40,
                400,
                300,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let _ = input::SetFocus(hwnd);
            let _ = cursor::SetCursorPos(120, 120);
            let _ = drain_messages(hwnd);

            let click_props = ptp_usage_props(false);
            let mut h1: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeInputDeviceInjection(
                    HID_PAGE_DIGITIZER,
                    HID_USAGE_TOUCH_PAD,
                    click_props.as_ptr().cast(),
                    click_props.len() as u32,
                    null_mut(),
                    3,
                    &mut h1,
                ),
                TRUE
            );
            let g1 = DeviceGuard(h1);

            // Step through all valid contact max values 1..=5 on a single live PTP device
            // before any input report, preserving LastError and observing GetPointerDevice(s)
            // + SPI V1 maxSupportedContacts + V0 fourPlusContacts bit.
            for max_c in [1i32, 2, 3, 3, 4, 5] {
                let req = [val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, max_c, 0)];
                let cookie = 0x3230_0000 + max_c as u32;
                teb::set_last_error(cookie);
                assert_eq!(
                    NtUserSetFeatureReportResponse(h1, req.as_ptr().cast(), 1),
                    TRUE
                );
                assert_eq!(teb::last_error(), cookie);
                assert_eq!(query_device_contacts(h1), max_c as u16);
                assert_eq!(query_spi_contacts(), (max_c as u32, max_c >= 4));
            }

            // Multi-entry array (count = 7, max retail count): last valid entry wins.
            let seven = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 5, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 4, 1),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 3, 2),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 2, 3),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 5, 4),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 4, 5),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 1, 6),
            ];
            teb::set_last_error(0x3230_0077);
            assert_eq!(
                NtUserSetFeatureReportResponse(h1, seven.as_ptr().cast(), 7),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3230_0077);
            assert_eq!(query_device_contacts(h1), 1);
            assert_eq!(query_spi_contacts(), (1, false));

            // Add a second independent discrete-button PTP device (initial max = 4).
            let mut disc_props = ptp_usage_props(false);
            disc_props.retain(|u| u.page != HID_PAGE_BUTTON);
            for u in &mut disc_props {
                if u.page == HID_PAGE_DIGITIZER && u.usage == HID_USAGE_CONTACT_COUNT_MAX {
                    u.logical_maximum = 4;
                    u.physical_maximum = 4;
                }
            }
            disc_props.push(UsageProperties {
                level: 1,
                page: HID_PAGE_BUTTON,
                usage: HID_USAGE_BUTTON_2,
                logical_minimum: 0,
                logical_maximum: 1,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1,
            });
            disc_props.push(UsageProperties {
                level: 1,
                page: HID_PAGE_BUTTON,
                usage: HID_USAGE_BUTTON_3,
                logical_minimum: 0,
                logical_maximum: 1,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1,
            });
            let mut h2: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeInputDeviceInjection(
                    HID_PAGE_DIGITIZER,
                    HID_USAGE_TOUCH_PAD,
                    disc_props.as_ptr().cast(),
                    disc_props.len() as u32,
                    null_mut(),
                    3,
                    &mut h2,
                ),
                TRUE
            );
            let g2 = DeviceGuard(h2);
            assert_eq!(query_device_contacts(h1), 1);
            assert_eq!(query_device_contacts(h2), 4);
            assert_eq!(query_spi_contacts(), (4, true));

            // Contact processing observability:
            // On h1 (max_contacts = 1), a 2-finger tap truncates to 1 contact -> WM_LBUTTONDOWN
            // (not WM_RBUTTONDOWN), and a 2-finger vertical pan produces no WM_MOUSEWHEEL.
            let pan_start = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 400, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 300, 1),
            ];
            let pan_down = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 300, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 340, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 1, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 400, 1),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 340, 1),
            ];
            let f_up = [val(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 0, 0)];

            let _ = drain_messages(hwnd);
            assert_eq!(
                NtUserInjectDeviceInput(h1, pan_start.as_ptr().cast(), pan_start.len() as u32),
                TRUE
            );
            {
                let st = PTP_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let dev = st.devices.get(&(h1 as usize)).expect("live h1");
                assert_eq!(dev.tracker.active_contacts.len(), 1);
                assert!(dev.received_input_report);
            }
            assert_eq!(
                NtUserInjectDeviceInput(h1, f_up.as_ptr().cast(), f_up.len() as u32),
                TRUE
            );
            let tap1_msgs = drain_messages(hwnd);
            assert!(tap1_msgs.iter().any(|m| m.message == wm::LBUTTONDOWN));
            assert!(!tap1_msgs.iter().any(|m| m.message == wm::RBUTTONDOWN));

            assert_eq!(
                NtUserInjectDeviceInput(h1, pan_start.as_ptr().cast(), pan_start.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(h1, pan_down.as_ptr().cast(), pan_down.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(h1, f_up.as_ptr().cast(), f_up.len() as u32),
                TRUE
            );
            assert!(!drain_messages(hwnd).iter().any(|m| m.message == wm::MOUSEWHEEL));

            // After the first NtUserInjectDeviceInput on h1, NtUserSetFeatureReportResponse
            // MUST fail with ERROR_INVALID_PARAMETER without mutating h1's max_contacts.
            let try_raise = [val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 5, 0)];
            assert_eq!(
                NtUserSetFeatureReportResponse(h1, try_raise.as_ptr().cast(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(query_device_contacts(h1), 1);

            // h2 has not yet received any input report, so updating h2 to 2 contacts succeeds,
            // and the same 2-finger tap / pan yields WM_RBUTTONDOWN and WM_MOUSEWHEEL.
            let set_two = [val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 2, 0)];
            assert_eq!(
                NtUserSetFeatureReportResponse(h2, set_two.as_ptr().cast(), 1),
                TRUE
            );
            assert_eq!(query_device_contacts(h2), 2);
            assert_eq!(query_spi_contacts(), (2, false));

            let _ = drain_messages(hwnd);
            assert_eq!(
                NtUserInjectDeviceInput(h2, pan_start.as_ptr().cast(), pan_start.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(h2, f_up.as_ptr().cast(), f_up.len() as u32),
                TRUE
            );
            assert!(drain_messages(hwnd).iter().any(|m| m.message == wm::RBUTTONDOWN));

            assert_eq!(
                NtUserInjectDeviceInput(h2, pan_start.as_ptr().cast(), pan_start.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(h2, pan_down.as_ptr().cast(), pan_down.len() as u32),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(h2, f_up.as_ptr().cast(), f_up.len() as u32),
                TRUE
            );
            assert!(drain_messages(hwnd).iter().any(|m| m.message == wm::MOUSEWHEEL));

            // Now h2 is locked out too.
            assert_eq!(
                NtUserSetFeatureReportResponse(h2, try_raise.as_ptr().cast(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(query_device_contacts(h2), 2);

            // First report received while touchpad is disabled still locks out feature report updates.
            let mut h3: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeInputDeviceInjection(
                    HID_PAGE_DIGITIZER,
                    HID_USAGE_TOUCH_PAD,
                    click_props.as_ptr().cast(),
                    click_props.len() as u32,
                    null_mut(),
                    3,
                    &mut h3,
                ),
                TRUE
            );
            let g3 = DeviceGuard(h3);
            let set_three = [val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 3, 0)];
            assert_eq!(
                NtUserSetFeatureReportResponse(h3, set_three.as_ptr().cast(), 1),
                TRUE
            );
            assert_eq!(NtUserEnableTouchPad(FALSE), TRUE);
            assert_eq!(
                NtUserInjectDeviceInput(h3, f_up.as_ptr().cast(), f_up.len() as u32),
                TRUE
            );
            assert_eq!(NtUserEnableTouchPad(TRUE), TRUE);
            assert_eq!(
                NtUserSetFeatureReportResponse(h3, set_two.as_ptr().cast(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(query_device_contacts(h3), 3);

            drop(g3);
            drop(g2);
            drop(g1);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn feature_report_response_negative_validation_atomicity_and_16k_guard_pages() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = PtpResetGuard::new();

        const MEM_RESERVE: u32 = 0x2000;
        const MEM_RELEASE: u32 = 0x8000;
        const PAGE_READONLY: u32 = 0x02;
        const PAGE_READWRITE: u32 = 0x04;
        const PAGE_STRIDE: usize = 0x4000;
        const POINTER_DEVICE_INFO_SIZE: usize = 1080;
        const PT_TOUCH: u32 = 2;
        const PT_PEN: u32 = 3;
        const HID_USAGE_PAD_TYPE: u16 = 0x59;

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

        struct PointerGuard(usize);
        impl Drop for PointerGuard {
            fn drop(&mut self) {
                if self.0 != 0 {
                    unsafe { input::DestroySyntheticPointerDevice(self.0) };
                }
            }
        }

        unsafe fn device_contacts(h: HANDLE) -> u16 {
            let mut buf = [0u8; POINTER_DEVICE_INFO_SIZE];
            assert_eq!(NtUserGetPointerDevice(h, buf.as_mut_ptr()), TRUE);
            u16::from_le_bytes([buf[36], buf[37]])
        }

        unsafe {
            let props = ptp_usage_props(false);
            let mut h_ptp: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeInputDeviceInjection(
                    HID_PAGE_DIGITIZER,
                    HID_USAGE_TOUCH_PAD,
                    props.as_ptr().cast(),
                    props.len() as u32,
                    null_mut(),
                    3,
                    &mut h_ptp,
                ),
                TRUE
            );
            let g_ptp = DeviceGuard(h_ptp);
            assert_eq!(device_contacts(h_ptp), 5);

            // Incomplete (0x0D, 0x05) device missing Confidence must fail prop315 check.
            let mut bad_props = ptp_usage_props(false);
            bad_props
                .retain(|u| !(u.page == HID_PAGE_DIGITIZER && u.usage == HID_USAGE_CONFIDENCE));
            let mut h_incomplete: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeInputDeviceInjection(
                    HID_PAGE_DIGITIZER,
                    HID_USAGE_TOUCH_PAD,
                    bad_props.as_ptr().cast(),
                    bad_props.len() as u32,
                    null_mut(),
                    3,
                    &mut h_incomplete,
                ),
                TRUE
            );
            let g_incomplete = DeviceGuard(h_incomplete);

            let touch = PointerGuard(input::CreateSyntheticPointerDevice(PT_TOUCH, 2, 3));
            let pen = PointerGuard(input::CreateSyntheticPointerDevice(PT_PEN, 1, 3));
            assert_ne!(touch.0, 0);
            assert_ne!(pen.0, 0);

            let valid_one = [val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 3, 0)];

            // 1. Count out of range (0, 8, u32::MAX) checked before pointer/handle -> ERROR_INVALID_PARAMETER.
            for bad_cnt in [0u32, 8, u32::MAX] {
                assert_eq!(
                    NtUserSetFeatureReportResponse(null_mut(), null(), bad_cnt),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(
                    NtUserSetFeatureReportResponse(h_ptp, valid_one.as_ptr().cast(), bad_cnt),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // 2. NULL, low address, and misaligned pointers checked before handle -> ERROR_NOACCESS.
            assert_eq!(NtUserSetFeatureReportResponse(null_mut(), null(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                NtUserSetFeatureReportResponse(h_ptp, 0x1000usize as *const u8, 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            #[repr(align(4))]
            struct AlignedBuf([u8; 32]);
            let mut unaligned = AlignedBuf([0u8; 32]);
            for off in [1usize, 2, 3] {
                std::ptr::copy_nonoverlapping(
                    valid_one.as_ptr().cast::<u8>(),
                    unaligned.0.as_mut_ptr().add(off),
                    INPUT_INJECTION_VALUE_SIZE,
                );
                assert_eq!(
                    NtUserSetFeatureReportResponse(null_mut(), unaligned.0.as_ptr().add(off), 1),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
                assert_eq!(
                    NtUserSetFeatureReportResponse(h_ptp, unaligned.0.as_ptr().add(off), 1),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            }

            // 3. Invalid handles and non-PTP live devices -> ERROR_INVALID_PARAMETER.
            for bad_dev in [
                null_mut(),
                INVALID_HANDLE_VALUE,
                0x5B00_FFF0usize as HANDLE,
                touch.0 as HANDLE,
                pen.0 as HANDLE,
                input::FAKE_MOUSE_DEVICE as HANDLE,
                input::FAKE_KEYBOARD_DEVICE as HANDLE,
                h_incomplete,
            ] {
                assert_eq!(
                    NtUserSetFeatureReportResponse(bad_dev, valid_one.as_ptr().cast(), 1),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(device_contacts(h_ptp), 5);

            // 4. Invalid pages, usages (including unobservable 0x59 pad type), and out-of-range
            //    contact max values -> ERROR_INVALID_PARAMETER without mutating state.
            let bad_entries = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 0, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, -1, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 6, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, i32::MIN, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, i32::MAX, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_PAD_TYPE, 0, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_PAD_TYPE, 1, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT, 3, 0),
                val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_CONTACT_COUNT_MAX, 3, 0),
            ];
            for entry in bad_entries {
                let arr = [entry];
                assert_eq!(
                    NtUserSetFeatureReportResponse(h_ptp, arr.as_ptr().cast(), 1),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(device_contacts(h_ptp), 5);
            }

            // 5. Atomicity: any trailing invalid entry rejects the entire array with zero mutation.
            let atomic_bad_range = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 2, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 6, 1),
            ];
            assert_eq!(
                NtUserSetFeatureReportResponse(h_ptp, atomic_bad_range.as_ptr().cast(), 2),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(device_contacts(h_ptp), 5);

            let atomic_bad_pad = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 2, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_PAD_TYPE, 0, 1),
            ];
            assert_eq!(
                NtUserSetFeatureReportResponse(h_ptp, atomic_bad_pad.as_ptr().cast(), 2),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(device_contacts(h_ptp), 5);

            let atomic_seven_bad_last = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 2, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 3, 1),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 4, 2),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 1, 3),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 2, 4),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 3, 5),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 0, 6),
            ];
            assert_eq!(
                NtUserSetFeatureReportResponse(h_ptp, atomic_seven_bad_last.as_ptr().cast(), 7),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(device_contacts(h_ptp), 5);

            // 6. 16 KiB guard pages: PAGE_NOACCESS straddle, PAGE_GUARD straddle, unaligned
            //    before guard page, and positive PAGE_READONLY input buffer.
            let base = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | memory::MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let _vm = VmGuard(base);
            let region = base as *mut u8;

            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    memory::PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let straddle_1 = region.add(PAGE_STRIDE - 8); // 4-byte aligned, straddles 12B struct
            std::ptr::copy_nonoverlapping(valid_one.as_ptr().cast::<u8>(), straddle_1, 8);
            assert_eq!(NtUserSetFeatureReportResponse(h_ptp, straddle_1, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(device_contacts(h_ptp), 5);

            let straddle_2 = region.add(PAGE_STRIDE - 20); // 4-byte aligned, straddles 24B array
            std::ptr::copy_nonoverlapping(valid_one.as_ptr().cast::<u8>(), straddle_2, 12);
            assert_eq!(NtUserSetFeatureReportResponse(h_ptp, straddle_2, 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(device_contacts(h_ptp), 5);

            let unaligned_ok_range = region.add(PAGE_STRIDE - 13);
            std::ptr::copy_nonoverlapping(valid_one.as_ptr().cast::<u8>(), unaligned_ok_range, 12);
            assert_eq!(
                NtUserSetFeatureReportResponse(h_ptp, unaligned_ok_range, 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(device_contacts(h_ptp), 5);

            assert_eq!(
                memory::VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE | memory::PAGE_GUARD,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(NtUserSetFeatureReportResponse(h_ptp, straddle_1, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(device_contacts(h_ptp), 5);

            // PAGE_READONLY full aligned array must succeed because `values` is read-only input.
            let ro_arr = [
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 4, 0),
                val(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 2, 1),
            ];
            std::ptr::copy_nonoverlapping(
                ro_arr.as_ptr().cast::<u8>(),
                region,
                ro_arr.len() * INPUT_INJECTION_VALUE_SIZE,
            );
            assert_eq!(
                memory::VirtualProtect(region.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(NtUserSetFeatureReportResponse(h_ptp, region, 2), TRUE);
            assert_eq!(device_contacts(h_ptp), 2);

            // 7. Removed PTP handle immediately fails with ERROR_INVALID_PARAMETER.
            let stale = h_ptp;
            drop(g_ptp);
            assert_eq!(
                NtUserSetFeatureReportResponse(stale, valid_one.as_ptr().cast(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            drop(g_incomplete);
        }
    }
}
