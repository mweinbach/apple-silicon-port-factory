//! Guest-local Win64 `win32u!NtUserSetInteractiveCtrlRotationAngle` and
//! matching `user32!#2594` (`-noname` direct alias) implementation as a
//! submodule of `win32u::dial319`.
//!
//! # Primary factual ABI & behavior evidence (static retail PE analysis)
//! Verified against Microsoft retail x64 images:
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` (`reference-qnt2bcs5/win32kfull.sys`):
//!   - `NtUserSetInteractiveCtrlRotationAngle` (`0x2a60e0`):
//!     `(device_id: u32, component_type: u32, haptics_mode: u32, resolution: i32) -> BOOL`.
//!     Clamps `component_type` outside `1..=8` (`(component_type - 1) > 7`) to
//!     `3` (Dial) at `0x2a610a..0x2a6119`, dispatches to
//!     `InteractiveControlManager::SetDeviceComponentResolution` (`0x2ddb44`),
//!     and unconditionally returns `TRUE` (`1`, `0x2a614c`) preserving `LastError`.
//!   - `InteractiveControlManager::SetDeviceComponentResolution` (`0x2ddb44`):
//!     iterates attached live devices matching `device_id == 0 || dev.ic_id == device_id`
//!     (full `u32` match at `0x2ddbd1`), invokes `Device::SetComponentResolution`
//!     (`0x15d580`), and when `device_id == 0 && clamped_component_type == 3`
//!     persists `resolution` as manager default (`0x2ddc31..0x2ddc3b`).
//!   - `Device::SetComponentResolution` (`0x15d580`) + OS-scaling fallback (`0x15d8f6`):
//!     switch at `0x15d636` accepts only component types `2` (Slider), `3` (Dial),
//!     and `4` (Wheel); types `1, 5, 6, 7, 8` return `STATUS_NOT_SUPPORTED`
//!     (`0xc00000bb`) without modifying component resolution or accumulator.
//!     Synthetic HID devices without a hardware Resolution Multiplier feature cap
//!     hit `HIDP_STATUS_USAGE_NOT_FOUND` (`0xc0110004`) at `0x15d8f6`, fall back
//!     to OS software quantization (`0x15d951..0x15d97a`: uses `resolution` if
//!     nonzero, else native `unit_one`), and clear the component accumulator to
//!     `0` (`0x15d984`). No haptics output is synthesized (`haptics_mode` ignored).
//!   - `ParseInputReport` (`0x261757..0x2617b1`):
//!     accumulates unit-scaled dial delta, quantizes via truncating division by
//!     effective resolution (`ticks = total / res`, `emitted = ticks * res`,
//!     `acc = total - emitted`), computed here in widened/checked `i64` arithmetic
//!     to avoid `i32` overflow and `i32::MIN / -1` divide traps.
//!   - `Device::DetectChange` (`0x15e1eb..0x15e1f6`):
//!     sets `BIT_ROTATION` (`WM_INTERACTIVECONTROL_ROTATION = 0x02EF`) only when
//!     quantized `rotation_delta != 0`, suppressing zero-delta rotation messages.
//! - Retail `user32.dll` (`10240`, `26100`, `28000`):
//!   - Win10 `10240` (`reference-grafymqd/user32.dll`): `#2594` is empty (`RVA 0`).
//!   - Win11 (`reference-ke1f8san`, `reference-s4sfy981`, `reference-e2upfpup`):
//!     `#2594` is a direct `-noname` tail jump (`0x74490` / `0x75730`) to
//!     `win32u.dll!NtUserSetInteractiveCtrlRotationAngle`.

use super::DIAL_STATE;
use crate::types::{BOOL, TRUE};

const COMP_TYPE_DIAL: u32 = 3;

/// Clamps `component_type` outside `1..=8` to `3` (Dial), matching
/// `win32kfull!NtUserSetInteractiveCtrlRotationAngle` (`0x2a610a..0x2a6119`).
#[inline]
pub(super) fn clamp_component_type(component_type: u32) -> u32 {
    if component_type.wrapping_sub(1) > 7 {
        COMP_TYPE_DIAL
    } else {
        component_type
    }
}

/// Quantizes a unit-scaled dial rotation delta against the device's effective
/// software resolution (`win32kfull!ParseInputReport` `0x261757..0x2617b1`),
/// using widened/checked `i64` arithmetic so `i32::MIN / -1`, extreme
/// resolutions, and large accumulated deltas cannot overflow or trap.
///
/// Effective resolution matches retail `0x15d951..0x15d959`:
/// - `configured_resolution != 0` => `configured_resolution`
/// - `configured_resolution == 0` => `unit_one` (native step)
///
/// Returns `0` when `unit_one == 0` (`0x2616d7`) or when the accumulated delta
/// has not yet crossed one full resolution step (retaining the remainder in
/// `*acc`).
pub(super) fn quantize_dial_delta(
    acc: &mut i32,
    scaled: i32,
    configured_resolution: i32,
    unit_one: i32,
) -> i32 {
    if unit_one == 0 {
        return 0;
    }
    let eff_res = if configured_resolution != 0 {
        configured_resolution
    } else {
        unit_one
    };
    // Two i32 values fit in i64, and the remainder is smaller than |eff_res|.
    let total = i64::from(*acc) + i64::from(scaled);
    *acc = (total % i64::from(eff_res)) as i32;
    let emitted = total - i64::from(*acc);
    emitted.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Sets the software rotation quantization angle / component resolution for a
/// live Interactive Control device (`device_id != 0`) or all devices + defaults
/// (`device_id == 0`) (`win32kfull.sys` `0x2a60e0` -> `0x2ddb44` -> `0x15d580`
/// -> `0x15d8f6`; `user32!#2594` `-noname` direct alias).
///
/// No haptics controller exists in the guest runtime, so `haptics_mode` is
/// accepted per Win64 ABI without synthesizing haptics output.
pub unsafe extern "win64" fn NtUserSetInteractiveCtrlRotationAngle(
    device_id: u32,
    component_type: u32,
    _haptics_mode: u32,
    resolution: i32,
) -> BOOL {
    let comp_type = clamp_component_type(component_type);

    let mut mgr = DIAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    mgr.prune_dead();

    // Retail `Device::SetComponentResolution` (`0x15d636..0x15d64f`):
    // only component types 2 (Slider), 3 (Dial), and 4 (Wheel) are supported;
    // types 1, 5, 6, 7, 8 leave device state and accumulators untouched.
    // Within `ParseInputReport` (`0x261632`), only type 3 (Dial) feeds
    // `rotation_delta`, so only type 3 mutates `rotation_resolution` and
    // resets `rotation_acc` (`0x15d8f6..0x15d988`).
    if comp_type == COMP_TYPE_DIAL {
        for dev in &mut mgr.devices {
            if device_id != 0 && dev.ic_id as u32 != device_id {
                continue;
            }
            dev.rotation_resolution = resolution;
            dev.rotation_acc = 0;
        }
        // Retail `0x2ddc31..0x2ddc3b`: device_id == 0 && comp_type == 3
        // persists default resolution for subsequently attached devices.
        if device_id == 0 {
            mgr.default_rotation_resolution = resolution;
        }
    }

    // Retail `0x2a614c`: unconditionally returns TRUE, preserving LastError.
    TRUE
}

#[cfg(test)]
mod tests {
    use super::super::{
        DialManager, NtUserGetInteractiveControlDeviceInfo, NtUserGetInteractiveControlInfo,
        NtUserSetInteractiveControlFocus, CONTROL_INFO_SIZE, DEVICE_INFO_SIZE, DIAL_STATE,
        HID_PAGE_BUTTON, HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, HID_USAGE_INTERACTIVE_CONTROL,
        STATE_BUTTON_1,
    };
    use super::*;
    use crate::misc::win32u::{
        NtUserInitializeInputDeviceInjection, NtUserInjectDeviceInput, NtUserRemoveInjectionDevice,
    };
    use crate::strings::to_wide_z;
    use crate::teb;
    use crate::types::{FALSE, HANDLE, HWND};
    use crate::user32::input::ext::{InputInjectionValue, UsageProperties};
    use crate::user32::{
        class, cursor, input, message, window, wm, ws, MSG, TEST_SERIAL,
        WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::ptr::{null, null_mut};

    const PM_REMOVE: u32 = 0x0001;
    const WM_IC_ROTATION: u32 = 0x02EF;
    const WM_IC_BTN1_DOWN: u32 = 0x02F1;
    const WHEEL_DELTA: i16 = 120;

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

    fn dial_usages_centideg() -> Vec<UsageProperties> {
        vec![
            // English Rotation (0x14), exp = -2 (0x0E) -> unit_one = 1 (0.01 deg/tick)
            usage_prop(
                1,
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_DIAL,
                -36000,
                36000,
                0x14,
                0x0E,
                -36000,
                36000,
            ),
            usage_prop(1, HID_PAGE_BUTTON, 1, 0, 1, 0, 0, 0, 1),
        ]
    }

    fn dial_usages_whole_deg() -> Vec<UsageProperties> {
        vec![
            // English Rotation (0x14), exp = 0 -> unit_one = 100 (1.00 deg/tick)
            usage_prop(
                1,
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_DIAL,
                -360,
                360,
                0x14,
                0x00,
                -360,
                360,
            ),
            usage_prop(1, HID_PAGE_BUTTON, 1, 0, 1, 0, 0, 0, 1),
        ]
    }

    fn dial_usages_wide() -> Vec<UsageProperties> {
        vec![
            // Wide logical range with pmin == pmax == 0 (1:1 HID scaling, unit_one = 1)
            // for live i32::MIN / -1 and i32::MAX accumulator-overflow verification.
            usage_prop(
                1,
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_DIAL,
                i32::MIN,
                i32::MAX,
                0x14,
                0x0E,
                0,
                0,
            ),
            usage_prop(1, HID_PAGE_BUTTON, 1, 0, 1, 0, 0, 0, 1),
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
        while message::PeekMessageW(
            &mut msg,
            hwnd,
            wm::MOUSEWHEEL,
            super::super::WM_IC_LAST,
            PM_REMOVE,
        ) != FALSE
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
    fn export_and_user32_ordinal_2594_match_retail_contract() {
        let rot = crate::lookup("win32u.dll", "NtUserSetInteractiveCtrlRotationAngle")
            .expect("win32u!NtUserSetInteractiveCtrlRotationAngle");
        assert_eq!(crate::lookup_ordinal("user32.dll", 2594), Some(rot));

        for name in ["SetInteractiveCtrlRotationAngle", "#2594"] {
            assert!(
                crate::lookup("user32.dll", name).is_none(),
                "private ordinal must stay -noname: {name}"
            );
        }
    }

    #[test]
    fn clamp_and_quantize_checked_overflow_edge_cases() {
        assert_eq!(clamp_component_type(0), 3);
        for valid in 1u32..=8 {
            assert_eq!(clamp_component_type(valid), valid);
        }
        assert_eq!(clamp_component_type(9), 3);
        assert_eq!(clamp_component_type(u32::MAX), 3);

        // unit_one == 0 suppresses quantization cleanly.
        let mut acc = 123;
        assert_eq!(quantize_dial_delta(&mut acc, 50, 100, 0), 0);
        assert_eq!(acc, 123);

        // i32::MIN divided by -1 must not trap or panic.
        let mut acc = 0;
        assert_eq!(quantize_dial_delta(&mut acc, i32::MIN, -1, 1), i32::MIN);
        assert_eq!(acc, 0);

        // Large accumulation across i32::MAX boundary with resolution = i32::MAX.
        let mut acc = 0;
        assert_eq!(quantize_dial_delta(&mut acc, 1_500_000_000, i32::MAX, 1), 0);
        assert_eq!(acc, 1_500_000_000);
        assert_eq!(
            quantize_dial_delta(&mut acc, 1_500_000_000, i32::MAX, 1),
            i32::MAX
        );
        assert_eq!(acc, 852_516_353);

        // Negative resolution = i32::MIN saturates cleanly without trap.
        let mut acc = 0;
        assert_eq!(quantize_dial_delta(&mut acc, i32::MAX, i32::MIN, 1), 0);
        assert_eq!(acc, i32::MAX);
        assert_eq!(quantize_dial_delta(&mut acc, 1, i32::MIN, 1), i32::MAX);
        assert_eq!(acc, 0);

        // Negative non-extreme resolution matches retail truncating idiv/imul.
        let mut acc = 0;
        assert_eq!(quantize_dial_delta(&mut acc, 250, -100, 1), 200);
        assert_eq!(acc, 50);
        assert_eq!(quantize_dial_delta(&mut acc, -250, -100, 1), -200);
        assert_eq!(acc, 0);
    }

    #[test]
    fn live_dial_quantization_suppression_reset_clamping_and_overflow() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _reset = DialResetGuard::new();

        unsafe {
            let (hwnd, cls) = make_window("rotation324_win_main");
            let _ = drain_messages(hwnd);

            let usages = dial_usages_centideg();
            let dial = create_dial(&usages);
            assert_eq!(NtUserSetInteractiveControlFocus(1, 0, hwnd), TRUE);
            let _ = drain_messages(hwnd);

            // Unknown device / haptics mode still returns TRUE, preserves LastError, no haptics.
            teb::set_last_error(0x3240_0001);
            assert_eq!(NtUserSetInteractiveCtrlRotationAngle(99, 3, 2, 500), TRUE);
            assert_eq!(teb::last_error(), 0x3240_0001);
            assert_eq!(
                NtUserSetInteractiveCtrlRotationAngle(0x0001_0001, 3, 1, 500),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3240_0001);

            // Configure device 1 dial resolution = 100 (1.00 deg); non-zero haptics_mode ignored.
            assert_eq!(NtUserSetInteractiveCtrlRotationAngle(1, 3, 1, 100), TRUE);
            assert_eq!(teb::last_error(), 0x3240_0001);
            let mut dev_buf = [0u8; DEVICE_INFO_SIZE];
            assert_eq!(
                NtUserGetInteractiveControlDeviceInfo(1, dev_buf.as_mut_ptr()),
                TRUE
            );
            assert_eq!(rd_u32(&dev_buf, 0x20), 1); // no haptics controller
            assert_eq!(rd_u32(&dev_buf, 0x24), 0); // waveform_count == 0

            // Sub-step +40 -> zero-delta rotation message suppressed (0x15e1eb).
            let r_sub1 = [inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 40)];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_sub1.as_ptr().cast(), r_sub1.len() as u32),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty());

            // Sub-step +40 with Button 1 press -> BTN1_DOWN posted, ROTATION still suppressed;
            // GetInteractiveControlInfo observes rotation_delta == 0.
            let r_sub2_btn = [
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 40),
                inj_val(HID_PAGE_BUTTON, 1, 1),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(
                    dial.0,
                    r_sub2_btn.as_ptr().cast(),
                    r_sub2_btn.len() as u32
                ),
                TRUE
            );
            let msgs = drain_messages(hwnd);
            assert!(!msgs.iter().any(|m| m.message == WM_IC_ROTATION));
            let btn_msg = msgs
                .iter()
                .find(|m| m.message == WM_IC_BTN1_DOWN)
                .expect("BTN1_DOWN posted");
            let mut info = [0u8; CONTROL_INFO_SIZE];
            assert_eq!(
                NtUserGetInteractiveControlInfo(btn_msg.wparam as u32, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(rd_u32(&info, 0x14), STATE_BUTTON_1);
            assert_eq!(rd_u32(&info, 0x18) as i32, 0);

            // +30 crosses threshold (40 + 40 + 30 = 110 -> emits 100, acc = 10).
            let r_cross = [
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 30),
                inj_val(HID_PAGE_BUTTON, 1, 1),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_cross.as_ptr().cast(), r_cross.len() as u32),
                TRUE
            );
            let msgs = drain_messages(hwnd);
            let rot_msg = msgs
                .iter()
                .find(|m| m.message == WM_IC_ROTATION)
                .expect("ROTATION emitted");
            assert_eq!(rot_msg.lparam, 100);
            assert_eq!(
                NtUserGetInteractiveControlInfo(rot_msg.wparam as u32, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(rd_u32(&info, 0x18) as i32, 100);

            // +295 -> 10 + 295 = 305 -> emits 300, acc = 5.
            let r_multi = [
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 295),
                inj_val(HID_PAGE_BUTTON, 1, 1),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_multi.as_ptr().cast(), r_multi.len() as u32),
                TRUE
            );
            let msgs = drain_messages(hwnd);
            let rot_msg = msgs
                .iter()
                .find(|m| m.message == WM_IC_ROTATION)
                .expect("multi-tick ROTATION");
            assert_eq!(rot_msg.lparam, 300);
            assert_eq!(
                NtUserGetInteractiveControlInfo(rot_msg.wparam as u32, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(rd_u32(&info, 0x18) as i32, 300);

            // Unsupported/non-dial component types inside 1..=8 (1, 2, 4, 5, 8) must NOT
            // change dial resolution or reset accumulator (acc = 5 -> +60 = 65 -> +35 = 100).
            let r_60 = [
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 60),
                inj_val(HID_PAGE_BUTTON, 1, 1),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_60.as_ptr().cast(), r_60.len() as u32),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty());
            for non_dial in [1u32, 2, 4, 5, 6, 7, 8] {
                assert_eq!(
                    NtUserSetInteractiveCtrlRotationAngle(1, non_dial, 0, 500),
                    TRUE
                );
            }
            let r_35 = [
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 35),
                inj_val(HID_PAGE_BUTTON, 1, 1),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_35.as_ptr().cast(), r_35.len() as u32),
                TRUE
            );
            let msgs = drain_messages(hwnd);
            let rot_msg = msgs
                .iter()
                .find(|m| m.message == WM_IC_ROTATION)
                .expect("acc preserved across non-dial comp types");
            assert_eq!(rot_msg.lparam, 100);

            // Out-of-range comp_type (0 and 9) clamps to 3 (Dial) and resets acc (0x15d8f6).
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_60.as_ptr().cast(), r_60.len() as u32),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty()); // acc == 60
            assert_eq!(NtUserSetInteractiveCtrlRotationAngle(1, 0, 0, 100), TRUE); // resets acc to 0
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_60.as_ptr().cast(), r_60.len() as u32),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty()); // 0 + 60 < 100 -> suppressed!
            assert_eq!(NtUserSetInteractiveCtrlRotationAngle(1, 9, 0, 200), TRUE); // clamps to 3, res=200, acc=0
            let r_150 = [
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 150),
                inj_val(HID_PAGE_BUTTON, 1, 1),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_150.as_ptr().cast(), r_150.len() as u32),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty()); // 150 < 200
            let r_50 = [
                inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 50),
                inj_val(HID_PAGE_BUTTON, 1, 1),
            ];
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_50.as_ptr().cast(), r_50.len() as u32),
                TRUE
            );
            let msgs = drain_messages(hwnd);
            let rot_msg = msgs
                .iter()
                .find(|m| m.message == WM_IC_ROTATION)
                .expect("clamped comp_type=9 res=200");
            assert_eq!(rot_msg.lparam, 200);
            assert_eq!(
                NtUserGetInteractiveControlInfo(rot_msg.wparam as u32, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(rd_u32(&info, 0x18) as i32, 200);

            // Promotion mode 1 (scroll) also suppresses sub-step wheel synthesis.
            assert_eq!(NtUserSetInteractiveControlFocus(1, 1, hwnd), TRUE);
            let _ = input::SetFocus(hwnd);
            let _ = cursor::SetCursorPos(40, 40);
            let _ = drain_messages(hwnd);
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_150.as_ptr().cast(), r_150.len() as u32),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty());
            assert_eq!(
                NtUserInjectDeviceInput(dial.0, r_50.as_ptr().cast(), r_50.len() as u32),
                TRUE
            );
            let wheel_msgs = drain_messages(hwnd);
            let wheel = wheel_msgs
                .iter()
                .find(|m| m.message == wm::MOUSEWHEEL)
                .expect("quantized scroll wheel");
            assert_eq!(((wheel.wparam >> 16) as u16) as i16, -WHEEL_DELTA);

            // Device 2 (whole-degree native unit_one = 100) + resolution = 0 reset + broadcast default.
            let whole = dial_usages_whole_deg();
            let dial2 = create_dial(&whole);
            assert_eq!(NtUserSetInteractiveControlFocus(2, 0, hwnd), TRUE);
            let _ = drain_messages(hwnd);
            assert_eq!(NtUserSetInteractiveCtrlRotationAngle(2, 3, 0, 250), TRUE);
            let r_1 = [inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 1)];
            assert_eq!(
                NtUserInjectDeviceInput(dial2.0, r_1.as_ptr().cast(), 1),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty()); // acc = 100 < 250
            assert_eq!(
                NtUserInjectDeviceInput(dial2.0, r_1.as_ptr().cast(), 1),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty()); // acc = 200 < 250
            assert_eq!(
                NtUserInjectDeviceInput(dial2.0, r_1.as_ptr().cast(), 1),
                TRUE
            );
            let msgs2 = drain_messages(hwnd);
            let rot2 = msgs2
                .iter()
                .find(|m| m.message == WM_IC_ROTATION)
                .expect("whole-deg quantized 250");
            assert_eq!(rot2.lparam, 250); // acc = 50
                                          // Reset resolution to 0 -> restores native unit_one (100) and resets acc = 0.
            assert_eq!(NtUserSetInteractiveCtrlRotationAngle(2, 3, 0, 0), TRUE);
            assert_eq!(
                NtUserInjectDeviceInput(dial2.0, r_1.as_ptr().cast(), 1),
                TRUE
            );
            let msgs2 = drain_messages(hwnd);
            let rot2 = msgs2
                .iter()
                .find(|m| m.message == WM_IC_ROTATION)
                .expect("native unit_one=100 after res=0");
            assert_eq!(rot2.lparam, 100);
            assert_eq!(
                NtUserGetInteractiveControlInfo(rot2.wparam as u32, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(rd_u32(&info, 0x18) as i32, 100);

            // Broadcast device_id == 0 sets default for subsequently attached device 3.
            assert_eq!(NtUserSetInteractiveCtrlRotationAngle(0, 3, 0, 150), TRUE);
            // Non-dial broadcast must NOT overwrite default_rotation_resolution.
            assert_eq!(NtUserSetInteractiveCtrlRotationAngle(0, 2, 0, 999), TRUE);
            let wide = dial_usages_wide();
            let dial3 = create_dial(&wide);
            assert_eq!(NtUserSetInteractiveControlFocus(3, 0, hwnd), TRUE);
            let _ = drain_messages(hwnd);
            let r_100 = [inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 100)];
            assert_eq!(
                NtUserInjectDeviceInput(dial3.0, r_100.as_ptr().cast(), 1),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty()); // inherited res=150
            let r_60_only = [inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, 60)];
            assert_eq!(
                NtUserInjectDeviceInput(dial3.0, r_60_only.as_ptr().cast(), 1),
                TRUE
            );
            let msgs3 = drain_messages(hwnd);
            let rot3 = msgs3
                .iter()
                .find(|m| m.message == WM_IC_ROTATION)
                .expect("inherited default res=150");
            assert_eq!(rot3.lparam, 150);

            // Live overflow verification on wide dial:
            // (a) res = i32::MAX, two 1.5e9 injections accumulate safely in i64
            // without i32 wraparound and report i32::MAX via GetInteractiveControlInfo.
            assert_eq!(
                NtUserSetInteractiveCtrlRotationAngle(3, 3, 0, i32::MAX),
                TRUE
            );
            let r_big = [inj_val(
                HID_PAGE_GENERIC_DESKTOP,
                HID_USAGE_DIAL,
                1_500_000_000,
            )];
            assert_eq!(
                NtUserInjectDeviceInput(dial3.0, r_big.as_ptr().cast(), 1),
                TRUE
            );
            assert!(drain_messages(hwnd).is_empty());
            assert_eq!(
                NtUserInjectDeviceInput(dial3.0, r_big.as_ptr().cast(), 1),
                TRUE
            );
            let msgs3 = drain_messages(hwnd);
            let rot_ovf = msgs3
                .iter()
                .find(|m| m.message == WM_IC_ROTATION)
                .expect("checked overflow emits i32::MAX");
            assert_eq!(rot_ovf.lparam, i32::MAX as isize);
            assert_eq!(
                NtUserGetInteractiveControlInfo(rot_ovf.wparam as u32, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(rd_u32(&info, 0x18) as i32, i32::MAX);

            // (b) res = -1 with i32::MIN delta must not trigger signed divide trap.
            assert_eq!(NtUserSetInteractiveCtrlRotationAngle(3, 3, 0, -1), TRUE);
            let r_min = [inj_val(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_DIAL, i32::MIN)];
            assert_eq!(
                NtUserInjectDeviceInput(dial3.0, r_min.as_ptr().cast(), 1),
                TRUE
            );
            let msgs3 = drain_messages(hwnd);
            let rot_min = msgs3
                .iter()
                .find(|m| m.message == WM_IC_ROTATION)
                .expect("i32::MIN / -1 emits i32::MIN without trap");
            assert_eq!(rot_min.lparam, i32::MIN as isize);
            assert_eq!(
                NtUserGetInteractiveControlInfo(rot_min.wparam as u32, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(rd_u32(&info, 0x18) as i32, i32::MIN);

            drop(dial3);
            drop(dial2);
            drop(dial);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }
}
