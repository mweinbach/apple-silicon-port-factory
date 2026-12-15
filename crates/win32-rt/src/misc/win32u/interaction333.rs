//! Guest-local Win64 `win32u!NtUserSetProcessInteractionFlags` and matching
//! `user32!#2595` (`-noname` private ordinal direct alias), driving the
//! observable retail consumer `InteractiveControlDefaultScroller` for live
//! Surface Dial / Interactive Control promoted scroll and zoom routing
//! (`win32u::interaction333`).
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 and x86 images:
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` (`AD4A432B6CF0B6268BFD5143A39F4EFA`):
//!   - `NtUserSetProcessInteractionFlags` (`0x2a65a0`):
//!     `(zoom_type: u8, zoom_modifiers: u8, min_wheel_delta: u8) -> BOOL`.
//!     Reads only the low 8 bits (`cl`, `dl`, `r8b`), writes them directly to
//!     the current process's `tagPROCESSINFO` (`ppi + 0x3f9 = cl`,
//!     `ppi + 0x3f8 = dl`, `ppi + 0x3fa = r8b`), and unconditionally returns
//!     `TRUE` (`1`, `0x2a660a`) preserving `LastError`.
//!   - Cross-checked across Windows 11 `22000` (`win32kfull_22000_x64.sys`
//!     `0x2001f0`, `ppi + 0x409/0x408/0x40a`), Windows 10 `19041` x64
//!     (`win32kfull_19041_x64.sys` `0x202a70`, `ppi + 0x409/0x408/0x40a`), and
//!     Windows 10 `19041` x86 (`_NtUserSetProcessInteractionFlags@12`
//!     `0x159c41`, `ret 0xc`, `ppi + 0x271/0x270/0x272`).
//!   - Exhaustive scan of `win32kfull.sys` and `win32kbase.sys` (`26100.863`,
//!     `22000`, `19041` x64/x86) confirms `InteractiveControlDefaultScroller::Reset`
//!     (`0x2e12dc` in `26100`, `0x25828c` in `22000`, `0x259748` in `19041` x64,
//!     `0x1a3b9d` in `19041` x86) is the sole consumer of all three bytes; there
//!     are no synthetic pointer, touch gesture, or policy consumers.
//!   - `InteractiveControlDefaultScroller::Reset` (`0x2e12dc`):
//!     - Reads `zoom_type = ppi[0x3f9]`, `zoom_modifiers = ppi[0x3f8]`,
//!       `min_wheel_delta = ppi[0x3fa]`.
//!     - Normalization (`0x2e1380..0x2e139c`):
//!       - `zoom_type == 0 && zoom_modifiers == 0` -> `0x0102`
//!         (`zoom_type = 2` wheel zoom, `zoom_modifiers = 0x01` `VK_CONTROL`).
//!       - `zoom_type == 0 && zoom_modifiers != 0` -> `zoom_type = 2`,
//!         preserving caller `zoom_modifiers` (even if low 3 bits are 0).
//!       - `zoom_type != 0` -> preserves both `zoom_type` and `zoom_modifiers`
//!         (including `zoom_modifiers == 0` for modifier-less wheel or hotkey).
//!     - Effective minimum wheel delta (`0x2e139a..0x2e13fc`):
//!       - Scroll (`promotion_type == 1`): `max(MinWheelDelta=1, min_wheel_delta)`
//!         (when `min_wheel_delta == 0`, preserves `dial319`'s single-detent
//!         `120` scroll step).
//!       - Zoom (`promotion_type == 2`): `max(ZoomWheelDelta=120, min_wheel_delta)`
//!         (`ZoomWheelDelta` and `ZoomWheelDeltaForKbd` both default to `120`
//!         in `InteractiveControlSettings::m_Value` at `0x339070`).
//!   - `InteractiveControlDefaultScroller::GenerateWheelMessage` (`0x2e1120`),
//!     `SendZoomHotkey` (`0x2e142c`), and `SendZoomModifiers` (`0x2e1504`):
//!     - `SendZoomModifiers` checks bits `0..=2` in exact order:
//!       bit 0 (`0x01`) = `VK_CONTROL` (`0x11`),
//!       bit 1 (`0x02`) = `VK_MENU` (`0x12`),
//!       bit 2 (`0x04`) = `VK_SHIFT` (`0x10`); bits `3..=7` are ignored.
//!     - When `zoom_type == 2`: presses modifiers, injects `WM_MOUSEWHEEL`
//!       (`+delta` for positive rotation, `-delta` for negative rotation),
//!       then releases modifiers.
//!     - When `zoom_type != 2` (and `!= 0`, e.g. `1`): presses modifiers,
//!       injects `VK_OEM_PLUS` (`0xBB`, positive delta) or `VK_OEM_MINUS`
//!       (`0xBD`, negative delta) keydown+keyup, releases modifiers, and skips
//!       `WM_MOUSEWHEEL`.
//! - Retail `win32u.dll` (`22000`, `22621`, `26100.863`) & `user32.dll`:
//!   - `win32u.dll` exports `NtUserSetProcessInteractionFlags` as a direct syscall.
//!   - Win10 `10240` (`reference-grafymqd/user32.dll`): `#2595` is empty (`RVA 0`).
//!   - Win11 (`reference-ke1f8san`, `reference-s4sfy981`, `reference-e2upfpup`):
//!     `#2595` is a `-noname` direct IAT tail jump (`0x74530` / `0x757d0`) to
//!     `win32u.dll!NtUserSetProcessInteractionFlags`.

use crate::types::{BOOL, TRUE};
use crate::user32::input;
use std::sync::atomic::{AtomicU32, Ordering};

const ZOOM_TYPE_WHEEL: u8 = 2;

const ZOOM_MOD_CONTROL: u8 = 0x01;
const ZOOM_MOD_ALT: u8 = 0x02;
const ZOOM_MOD_SHIFT: u8 = 0x04;
const ZOOM_MOD_MASK: u8 = ZOOM_MOD_CONTROL | ZOOM_MOD_ALT | ZOOM_MOD_SHIFT;

const ZOOM_WHEEL_DELTA: u8 = 120;
const DEFAULT_SCROLL_WHEEL_DELTA: i16 = 120;

const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const KEYEVENTF_KEYUP: u32 = 0x0002;

const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_OEM_PLUS: u16 = 0xBB;
const VK_OEM_MINUS: u16 = 0xBD;

/// Exact modifier emission order in `win32kfull!InteractiveControlDefaultScroller::SendZoomModifiers`
/// (`0x2e1541..0x2e157e`).
const MODIFIER_KEYS: [(u8, u16); 3] = [
    (ZOOM_MOD_CONTROL, VK_CONTROL),
    (ZOOM_MOD_ALT, VK_MENU),
    (ZOOM_MOD_SHIFT, VK_SHIFT),
];

/// Lock-free process-wide storage mirroring `tagPROCESSINFO` bytes
/// `+0x3f8` (`zoom_modifiers`), `+0x3f9` (`zoom_type`), and `+0x3fa`
/// (`min_wheel_delta`) on Win11 `26100.863`.
static PROCESS_INTERACTION_FLAGS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomAction {
    Wheel,
    Hotkey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessInteractionFlags {
    zoom_type: u8,
    zoom_modifiers: u8,
    min_wheel_delta: u8,
}

impl ProcessInteractionFlags {
    #[inline]
    fn from_packed(raw: u32) -> Self {
        Self {
            zoom_modifiers: (raw & 0xFF) as u8,
            zoom_type: ((raw >> 8) & 0xFF) as u8,
            min_wheel_delta: ((raw >> 16) & 0xFF) as u8,
        }
    }

    #[inline]
    fn to_packed(self) -> u32 {
        u32::from(self.zoom_modifiers)
            | (u32::from(self.zoom_type) << 8)
            | (u32::from(self.min_wheel_delta) << 16)
    }

    /// Normalizes `(zoom_type, zoom_modifiers)` identically to
    /// `win32kfull!InteractiveControlDefaultScroller::Reset` (`0x2e136e..0x2e139c`)
    /// and `SendZoomHotkey` (`0x2e1460`) + `SendZoomModifiers` (`0x2e1541`).
    fn resolved_zoom_mode(self) -> (ZoomAction, u8) {
        let (eff_type, eff_mods) = if self.zoom_type == 0 {
            if self.zoom_modifiers == 0 {
                // Retail `0x2e1388`: mov word ptr [rsi + 0x34], 0x102
                (ZOOM_TYPE_WHEEL, ZOOM_MOD_CONTROL)
            } else {
                // Retail `0x2e1394`: mov byte ptr [rsi + 0x34], 2
                (ZOOM_TYPE_WHEEL, self.zoom_modifiers)
            }
        } else {
            (self.zoom_type, self.zoom_modifiers)
        };
        let action = if eff_type == ZOOM_TYPE_WHEEL {
            ZoomAction::Wheel
        } else {
            ZoomAction::Hotkey
        };
        (action, eff_mods & ZOOM_MOD_MASK)
    }

    /// Computes the effective wheel delta magnitude matching retail `Reset`
    /// (`0x2e139a..0x2e13fc`):
    /// - Zoom (`promotion_type == 2`): floored by `ZoomWheelDelta = 120`
    ///   (`max(120, min_wheel_delta)`).
    /// - Scroll (`promotion_type == 1`): applies `min_wheel_delta` (`1..=255`)
    ///   when non-zero, and preserves `dial319`'s single-detent `120` step
    ///   when `min_wheel_delta == 0`.
    fn effective_wheel_delta(self, zoom: bool) -> i16 {
        if zoom {
            i16::from(self.min_wheel_delta.max(ZOOM_WHEEL_DELTA))
        } else if self.min_wheel_delta != 0 {
            i16::from(self.min_wheel_delta)
        } else {
            DEFAULT_SCROLL_WHEEL_DELTA
        }
    }
}

#[inline]
fn current_flags() -> ProcessInteractionFlags {
    ProcessInteractionFlags::from_packed(PROCESS_INTERACTION_FLAGS.load(Ordering::Acquire))
}

/// RAII guard that presses requested zoom modifiers in exact retail
/// `SendZoomModifiers` order (`VK_CONTROL`, `VK_MENU`, `VK_SHIFT`) and releases
/// every key it pressed on drop so modifier state cannot leak.
struct ModifierGuard {
    pushed: [u16; 3],
    count: usize,
}

impl ModifierGuard {
    unsafe fn press(mask: u8) -> Self {
        let mut guard = Self {
            pushed: [0; 3],
            count: 0,
        };
        for &(bit, vk) in &MODIFIER_KEYS {
            if (mask & bit) != 0 {
                let already_down = input::async_down(vk as u8);
                if !already_down && input::inject::keyboard(vk, 0, 0, 0, 0) {
                    guard.pushed[guard.count] = vk;
                    guard.count += 1;
                }
            }
        }
        guard
    }
}

impl Drop for ModifierGuard {
    fn drop(&mut self) {
        for &vk in &self.pushed[..self.count] {
            let _ = input::inject::keyboard(vk, 0, KEYEVENTF_KEYUP, 0, 0);
        }
    }
}

/// Sets the calling process's Interactive Control default-scroller interaction
/// flags (`win32kfull.sys` `0x2a65a0`; `user32!#2595` `-noname` direct alias).
///
/// Reads only the low 8 bits of each parameter (`cl`, `dl`, `r8b`), stores
/// `(zoom_type, zoom_modifiers, min_wheel_delta)` process-wide, and
/// unconditionally returns `TRUE` preserving `LastError`.
pub unsafe extern "win64" fn NtUserSetProcessInteractionFlags(
    zoom_type: u32,
    zoom_modifiers: u32,
    min_wheel_delta: u32,
) -> BOOL {
    let flags = ProcessInteractionFlags {
        zoom_type: zoom_type as u8,
        zoom_modifiers: zoom_modifiers as u8,
        min_wheel_delta: min_wheel_delta as u8,
    };
    PROCESS_INTERACTION_FLAGS.store(flags.to_packed(), Ordering::Release);
    TRUE
}

/// Dispatches a promoted Surface Dial rotation (`promotion_type == 1` scroll or
/// `promotion_type == 2` zoom) strictly outside `DIAL_STATE`, honoring the
/// current process's `NtUserSetProcessInteractionFlags` configuration per
/// `win32kfull!InteractiveControlDefaultScroller` (`0x2e1050`, `0x2e1120`,
/// `0x2e12dc`, `0x2e142c`, `0x2e1504`).
pub(crate) unsafe fn dispatch_promoted_dial_rotation(promotion_type: u32, rotation_delta: i32) {
    if rotation_delta == 0 || (promotion_type != 1 && promotion_type != 2) {
        return;
    }

    let flags = current_flags();
    let zoom = promotion_type == 2;
    let mag = flags.effective_wheel_delta(zoom);
    // Retail `GenerateWheelDelta` (`0x2e10d6..0x2e10f3`):
    // zoom keeps rotation sign; scroll inverts rotation sign.
    let wheel_delta = if zoom {
        if rotation_delta > 0 {
            mag
        } else {
            -mag
        }
    } else if rotation_delta > 0 {
        -mag
    } else {
        mag
    };

    if !zoom {
        let _ = input::inject::mouse(0, 0, wheel_delta as u16 as u32, MOUSEEVENTF_WHEEL, 0, 0);
        return;
    }

    let (action, mods) = flags.resolved_zoom_mode();
    let _mod_guard = ModifierGuard::press(mods);
    match action {
        ZoomAction::Wheel => {
            let _ = input::inject::mouse(0, 0, wheel_delta as u16 as u32, MOUSEEVENTF_WHEEL, 0, 0);
        }
        ZoomAction::Hotkey => {
            // Retail `SendZoomHotkey` (`0x2e1475..0x2e14dc`):
            // positive delta -> VK_OEM_PLUS (0xBB); negative delta -> VK_OEM_MINUS (0xBD).
            let vk = if wheel_delta < 0 {
                VK_OEM_MINUS
            } else {
                VK_OEM_PLUS
            };
            let _ = input::inject::keyboard(vk, 0, 0, 0, 0);
            let _ = input::inject::keyboard(vk, 0, KEYEVENTF_KEYUP, 0, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::{
        NtUserGetInteractiveControlDeviceInfo, NtUserInitializeInputDeviceInjection,
        NtUserInjectDeviceInput, NtUserRemoveInjectionDevice, NtUserSetInteractiveControlFocus,
    };
    use crate::strings::to_wide_z;
    use crate::teb;
    use crate::types::{FALSE, HANDLE, HWND};
    use crate::user32::input::ext::{InputInjectionValue, UsageProperties};
    use crate::user32::{
        class, cursor, message, window, wm, ws, MSG, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::ptr::{null, null_mut};

    const PM_REMOVE: u32 = 0x0001;
    const MK_SHIFT: usize = 0x0004;
    const MK_CONTROL: usize = 0x0008;
    const WM_IC_ROTATION: u32 = 0x02EF;
    const WM_IC_LAST: u32 = 0x02F9;

    const HID_PAGE_GENERIC_DESKTOP: u16 = 0x01;
    const HID_USAGE_INTERACTIVE_CONTROL: u16 = 0x0E;
    const HID_USAGE_DIAL: u16 = 0x37;
    const HID_PAGE_BUTTON: u16 = 0x09;

    struct FlagsResetGuard;

    impl FlagsResetGuard {
        fn new() -> Self {
            PROCESS_INTERACTION_FLAGS.store(0, Ordering::Release);
            Self
        }
    }

    impl Drop for FlagsResetGuard {
        fn drop(&mut self) {
            PROCESS_INTERACTION_FLAGS.store(0, Ordering::Release);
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

    fn dial_usages() -> [UsageProperties; 2] {
        [
            UsageProperties {
                level: 1,
                page: HID_PAGE_GENERIC_DESKTOP,
                usage: HID_USAGE_DIAL,
                logical_minimum: -3600,
                logical_maximum: 3600,
                unit: 0x14,
                exponent: 0x0E,
                count: 1,
                physical_minimum: -3600,
                physical_maximum: 3600,
            },
            UsageProperties {
                level: 1,
                page: HID_PAGE_BUTTON,
                usage: 1,
                logical_minimum: 0,
                logical_maximum: 1,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: 0,
                physical_maximum: 1,
            },
        ]
    }

    fn inj_dial(delta: i32) -> [InputInjectionValue; 1] {
        [InputInjectionValue {
            page: HID_PAGE_GENERIC_DESKTOP,
            usage: HID_USAGE_DIAL,
            value: delta,
            index: 0,
        }]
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

    unsafe fn drain_input_messages(hwnd: HWND) -> Vec<MSG> {
        let mut out = Vec::new();
        let mut msg = std::mem::zeroed::<MSG>();
        while message::PeekMessageW(&mut msg, hwnd, wm::KEYDOWN, WM_IC_LAST, PM_REMOVE) != FALSE {
            assert!(out.len() < 1024);
            out.push(msg);
        }
        out
    }

    unsafe fn create_dial() -> (DeviceGuard, u32) {
        let usages = dial_usages();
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
        let mut buf = [0u8; 0x28];
        let mut found_id = 0u32;
        for cand in 1u32..=32u32 {
            if NtUserGetInteractiveControlDeviceInfo(cand, buf.as_mut_ptr()) == TRUE {
                found_id = cand;
            }
        }
        assert_ne!(found_id, 0);
        (DeviceGuard(h), found_id)
    }

    unsafe fn assert_no_stuck_modifiers() {
        for vk in [VK_CONTROL, VK_MENU, VK_SHIFT] {
            assert_eq!(
                input::GetAsyncKeyState(vk as i32) as u16 & 0x8000,
                0,
                "modifier vk=0x{vk:02x} leaked pressed state"
            );
        }
    }

    #[test]
    fn export_and_user32_ordinal_2595_match_retail_contract() {
        let proc_flags = crate::lookup("win32u.dll", "NtUserSetProcessInteractionFlags")
            .expect("win32u!NtUserSetProcessInteractionFlags");
        assert_eq!(crate::lookup_ordinal("user32.dll", 2595), Some(proc_flags));

        for name in ["SetProcessInteractionFlags", "#2595"] {
            assert!(
                crate::lookup("user32.dll", name).is_none(),
                "private ordinal must stay -noname: {name}"
            );
        }
    }

    #[test]
    fn retail_flag_truncation_normalization_and_min_delta_floors() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = FlagsResetGuard::new();

        // Default (0, 0, 0): wheel zoom with VK_CONTROL, scroll=120, zoom=120.
        let def = current_flags();
        assert_eq!(
            def.resolved_zoom_mode(),
            (ZoomAction::Wheel, ZOOM_MOD_CONTROL)
        );
        assert_eq!(def.effective_wheel_delta(false), 120);
        assert_eq!(def.effective_wheel_delta(true), 120);

        // Low-byte truncation (cl, dl, r8b) and LastError preservation.
        unsafe {
            teb::set_last_error(0x3330_0001);
            assert_eq!(
                NtUserSetProcessInteractionFlags(0x1234_0001, 0x5678_0005, 0x9ABC_003C),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3330_0001);
        }
        let cur = current_flags();
        assert_eq!(
            cur,
            ProcessInteractionFlags {
                zoom_type: 1,
                zoom_modifiers: 0x05,
                min_wheel_delta: 60,
            }
        );
        assert_eq!(
            cur.resolved_zoom_mode(),
            (ZoomAction::Hotkey, ZOOM_MOD_CONTROL | ZOOM_MOD_SHIFT)
        );
        assert_eq!(cur.effective_wheel_delta(false), 60);
        assert_eq!(cur.effective_wheel_delta(true), 120);

        // Retail Reset (0x2e1380..0x2e139c) normalization matrix:
        // (0, 0xF8) has non-zero zoom_modifiers -> skips 0x0102 default Ctrl,
        // then SendZoomModifiers masks to bits 0..=2 -> Wheel with NO modifiers.
        assert_eq!(
            ProcessInteractionFlags {
                zoom_type: 0,
                zoom_modifiers: 0xF8,
                min_wheel_delta: 0,
            }
            .resolved_zoom_mode(),
            (ZoomAction::Wheel, 0)
        );
        // (0, 0x04) -> Wheel with Shift only.
        assert_eq!(
            ProcessInteractionFlags {
                zoom_type: 0,
                zoom_modifiers: ZOOM_MOD_SHIFT,
                min_wheel_delta: 0,
            }
            .resolved_zoom_mode(),
            (ZoomAction::Wheel, ZOOM_MOD_SHIFT)
        );
        // (2, 0) -> explicit Wheel with NO modifiers (must NOT apply 0x0102 Ctrl default).
        assert_eq!(
            ProcessInteractionFlags {
                zoom_type: 2,
                zoom_modifiers: 0,
                min_wheel_delta: 0,
            }
            .resolved_zoom_mode(),
            (ZoomAction::Wheel, 0)
        );
        // (1, 0) -> Hotkey with NO modifiers.
        assert_eq!(
            ProcessInteractionFlags {
                zoom_type: 1,
                zoom_modifiers: 0,
                min_wheel_delta: 0,
            }
            .resolved_zoom_mode(),
            (ZoomAction::Hotkey, 0)
        );
        // Any zoom_type != 0 && != 2 (e.g. 3, 0xFF) takes Hotkey path.
        assert_eq!(
            ProcessInteractionFlags {
                zoom_type: 3,
                zoom_modifiers: 0xFF,
                min_wheel_delta: 200,
            }
            .resolved_zoom_mode(),
            (ZoomAction::Hotkey, ZOOM_MOD_MASK)
        );
        assert_eq!(
            ProcessInteractionFlags {
                zoom_type: 0,
                zoom_modifiers: 0,
                min_wheel_delta: 200,
            }
            .effective_wheel_delta(true),
            200
        );
        assert_eq!(
            ProcessInteractionFlags {
                zoom_type: 0,
                zoom_modifiers: 0,
                min_wheel_delta: 1,
            }
            .effective_wheel_delta(false),
            1
        );
        assert_eq!(
            ProcessInteractionFlags {
                zoom_type: 0,
                zoom_modifiers: 0,
                min_wheel_delta: 1,
            }
            .effective_wheel_delta(true),
            120
        );

        // Passing 0x100 in each arg truncates to (0, 0, 0) default.
        unsafe {
            assert_eq!(NtUserSetProcessInteractionFlags(0x100, 0x100, 0x100), TRUE);
        }
        assert_eq!(
            current_flags().resolved_zoom_mode(),
            (ZoomAction::Wheel, ZOOM_MOD_CONTROL)
        );
    }

    #[test]
    fn live_dial_promotion_observes_zoom_mode_modifiers_and_min_delta() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = FlagsResetGuard::new();

        unsafe {
            let (hwnd, cls) = make_window("interaction333_win_main");
            let _ = input::SetFocus(hwnd);
            let _ = cursor::SetCursorPos(60, 60);
            let _ = drain_input_messages(hwnd);

            let (dial, dev_id) = create_dial();

            // 1. Default (0, 0, 0) zoom (promotion_type = 2): Ctrl + WM_MOUSEWHEEL (+120).
            assert_eq!(NtUserSetInteractiveControlFocus(dev_id, 2, hwnd), TRUE);
            let _ = drain_input_messages(hwnd);
            let r_pos = inj_dial(45);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            let wh = msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("default zoom wheel");
            assert_eq!(wh.wparam & MK_CONTROL, MK_CONTROL);
            assert_eq!(wh.wparam & MK_SHIFT, 0);
            assert_eq!(((wh.wparam >> 16) as u16) as i16, 120);
            assert_no_stuck_modifiers();

            // 2. (0, 0x04, 0): zoom_type=0 -> Wheel, custom modifier Shift only (no Ctrl).
            teb::set_last_error(0x3330_0002);
            assert_eq!(
                NtUserSetProcessInteractionFlags(0, u32::from(ZOOM_MOD_SHIFT), 0),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3330_0002);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            let wh = msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("shift zoom wheel");
            assert_eq!(wh.wparam & MK_CONTROL, 0);
            assert_eq!(wh.wparam & MK_SHIFT, MK_SHIFT);
            assert_eq!(((wh.wparam >> 16) as u16) as i16, 120);
            assert!(msgs
                .iter()
                .any(|m| m.message == wm::KEYDOWN && m.wparam == VK_SHIFT as usize));
            assert!(msgs
                .iter()
                .any(|m| m.message == wm::KEYUP && m.wparam == VK_SHIFT as usize));
            assert_no_stuck_modifiers();

            // 3. (2, 0, 0): explicit Wheel zoom with NO modifiers.
            assert_eq!(NtUserSetProcessInteractionFlags(2, 0, 0), TRUE);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            let wh = msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("bare wheel zoom");
            assert_eq!(wh.wparam & (MK_CONTROL | MK_SHIFT), 0);
            assert_eq!(((wh.wparam >> 16) as u16) as i16, 120);
            assert!(!msgs
                .iter()
                .any(|m| matches!(m.message, wm::KEYDOWN | wm::SYSKEYDOWN)));
            assert_no_stuck_modifiers();

            // 4. (0, 0xF8, 0): non-zero high modifier bits suppress default Ctrl -> bare wheel.
            assert_eq!(NtUserSetProcessInteractionFlags(0, 0xF8, 0), TRUE);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            let wh = msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("high-bit-mod bare wheel");
            assert_eq!(wh.wparam & (MK_CONTROL | MK_SHIFT), 0);
            assert!(!msgs
                .iter()
                .any(|m| matches!(m.message, wm::KEYDOWN | wm::SYSKEYDOWN)));
            assert_no_stuck_modifiers();

            // 5. (2, 0x02, 0): Alt-only Wheel zoom -> WM_SYSKEYDOWN/UP(VK_MENU) + WM_MOUSEWHEEL.
            assert_eq!(
                NtUserSetProcessInteractionFlags(2, u32::from(ZOOM_MOD_ALT), 0),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            assert!(msgs
                .iter()
                .any(|m| m.message == wm::SYSKEYDOWN && m.wparam == VK_MENU as usize));
            assert!(msgs
                .iter()
                .any(|m| m.message == wm::SYSKEYUP && m.wparam == VK_MENU as usize));
            let wh = msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("alt zoom wheel");
            assert_eq!(wh.wparam & (MK_CONTROL | MK_SHIFT), 0);
            assert_no_stuck_modifiers();

            // 6. (1, 0x01, 0): Hotkey zoom (Ctrl + VK_OEM_PLUS / VK_OEM_MINUS, NO WM_MOUSEWHEEL).
            assert_eq!(
                NtUserSetProcessInteractionFlags(1, u32::from(ZOOM_MOD_CONTROL), 0),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            assert!(!msgs.iter().any(|m| m.message == wm::MOUSEWHEEL));
            let key_seq: Vec<(u32, usize)> = msgs
                .iter()
                .filter(|m| matches!(m.message, wm::KEYDOWN | wm::KEYUP))
                .map(|m| (m.message, m.wparam))
                .collect();
            assert_eq!(
                key_seq,
                vec![
                    (wm::KEYDOWN, VK_CONTROL as usize),
                    (wm::KEYDOWN, VK_OEM_PLUS as usize),
                    (wm::KEYUP, VK_OEM_PLUS as usize),
                    (wm::KEYUP, VK_CONTROL as usize),
                ]
            );
            assert_no_stuck_modifiers();

            let r_neg = inj_dial(-45);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_neg.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            assert!(!msgs.iter().any(|m| m.message == wm::MOUSEWHEEL));
            let key_seq: Vec<(u32, usize)> = msgs
                .iter()
                .filter(|m| matches!(m.message, wm::KEYDOWN | wm::KEYUP))
                .map(|m| (m.message, m.wparam))
                .collect();
            assert_eq!(
                key_seq,
                vec![
                    (wm::KEYDOWN, VK_CONTROL as usize),
                    (wm::KEYDOWN, VK_OEM_MINUS as usize),
                    (wm::KEYUP, VK_OEM_MINUS as usize),
                    (wm::KEYUP, VK_CONTROL as usize),
                ]
            );
            assert_no_stuck_modifiers();

            // 7. (3, 0x07, 0): non-0/non-2 zoom_type takes Hotkey path with Ctrl+Alt+Shift in order.
            assert_eq!(
                NtUserSetProcessInteractionFlags(3, u32::from(ZOOM_MOD_MASK), 0),
                TRUE
            );
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            assert!(!msgs.iter().any(|m| m.message == wm::MOUSEWHEEL));
            let key_seq: Vec<(u32, usize)> = msgs
                .iter()
                .filter(|m| {
                    matches!(
                        m.message,
                        wm::KEYDOWN | wm::KEYUP | wm::SYSKEYDOWN | wm::SYSKEYUP
                    )
                })
                .map(|m| (m.message, m.wparam))
                .collect();
            assert_eq!(
                key_seq,
                vec![
                    (wm::KEYDOWN, VK_CONTROL as usize),
                    (wm::KEYDOWN, VK_MENU as usize),
                    (wm::KEYDOWN, VK_SHIFT as usize),
                    (wm::KEYDOWN, VK_OEM_PLUS as usize),
                    (wm::KEYUP, VK_OEM_PLUS as usize),
                    (wm::KEYUP, VK_CONTROL as usize),
                    (wm::SYSKEYUP, VK_MENU as usize),
                    (wm::KEYUP, VK_SHIFT as usize),
                ]
            );
            assert_no_stuck_modifiers();

            // 8. min_wheel_delta (arg3 = 60 vs 200): scroll applies 60/200, zoom floors at 120.
            assert_eq!(NtUserSetProcessInteractionFlags(0, 0, 60), TRUE);
            assert_eq!(NtUserSetInteractiveControlFocus(dev_id, 1, hwnd), TRUE);
            let _ = drain_input_messages(hwnd);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            let wh = msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("scroll delta 60");
            assert_eq!(wh.wparam & (MK_CONTROL | MK_SHIFT), 0);
            assert_eq!(((wh.wparam >> 16) as u16) as i16, -60);

            assert_eq!(NtUserSetInteractiveControlFocus(dev_id, 2, hwnd), TRUE);
            let _ = drain_input_messages(hwnd);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            let wh = msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("zoom floored to 120");
            assert_eq!(wh.wparam & MK_CONTROL, MK_CONTROL);
            assert_eq!(((wh.wparam >> 16) as u16) as i16, 120);
            assert_no_stuck_modifiers();

            assert_eq!(NtUserSetProcessInteractionFlags(0, 0, 200), TRUE);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            let wh = msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("zoom delta 200");
            assert_eq!(wh.wparam & MK_CONTROL, MK_CONTROL);
            assert_eq!(((wh.wparam >> 16) as u16) as i16, 200);
            assert_no_stuck_modifiers();

            assert_eq!(NtUserSetInteractiveControlFocus(dev_id, 1, hwnd), TRUE);
            let _ = drain_input_messages(hwnd);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_neg.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            let wh = msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("scroll delta +200");
            assert_eq!(((wh.wparam >> 16) as u16) as i16, 200);

            // 9. Negative isolation: promotion_type = 0 (direct app mode) is NOT altered.
            assert_eq!(NtUserSetProcessInteractionFlags(1, 0x07, 200), TRUE);
            assert_eq!(NtUserSetInteractiveControlFocus(dev_id, 0, hwnd), TRUE);
            let _ = drain_input_messages(hwnd);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_pos.as_ptr().cast(), 1),
                TRUE
            );
            let msgs = drain_input_messages(hwnd);
            assert!(msgs
                .iter()
                .any(|m| m.message == WM_IC_ROTATION && m.lparam == 45));
            assert!(!msgs.iter().any(|m| {
                matches!(
                    m.message,
                    wm::MOUSEWHEEL | wm::KEYDOWN | wm::KEYUP | wm::SYSKEYDOWN | wm::SYSKEYUP
                )
            }));
            assert_no_stuck_modifiers();

            drop(dial);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }
}
