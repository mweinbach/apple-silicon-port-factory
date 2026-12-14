//! Verified guest-local Win64 `win32u.dll` input syscalls (`win32u::input_more`),
//! converting 8 remaining `win32u.dll` Wine 12 `-syscall` exceptions into
//! working native providers with observable guest-local effects:
//! - `NtUserInitializeInputDeviceInjection`
//! - `NtUserInjectDeviceInput`
//! - `NtUserMarkWindowForRawMouse`
//! - `NtUserShellRegisterHotKey`
//! - `NtUserEnableModernAppWindowKeyboardIntercept`
//! - `NtUserPromotePointer`
//! - `NtUserGetPointerProprietaryId`
//! - `NtUserSetBrokeredForeground`
//!
//! # Primary sources
//! - System Informer (`winsiderss/systeminformer` `phnt/include/ntuser.h`,
//!   MIT/CC0) for live-verified Win10/Win11 x64 syscall signatures, widths,
//!   return types, and remarks (`NtUserInitializeInputDeviceInjection`,
//!   `NtUserInjectDeviceInput`, `NtUserMarkWindowForRawMouse`,
//!   `NtUserShellRegisterHotKey`, `NtUserEnableModernAppWindowKeyboardIntercept`,
//!   `NtUserPromotePointer`, `NtUserGetPointerProprietaryId`,
//!   `NtUserSetBrokeredForeground`).
//! - Microsoft Learn Win32 SDK (`winuser.h`), `microsoft/windows-rs`, and
//!   MinGW-w64 `winuser.h` for `USAGE_PROPERTIES` (32 bytes) and
//!   `INPUT_INJECTION_VALUE` (12 bytes).
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for x64
//!   arity cross-checks (`NtUserPromotePointer` = 2,
//!   `NtUserSetBrokeredForeground` = 1).
//! - Wine 12 (`dlls/win32u/win32u.spec`, `dlls/user32/user32.spec`,
//!   LGPL-2.1-or-later) for syscall names and private ordinal mappings.
//!
//! # Documented limits
//! - All state stays strictly guest-local (virtual desktop, guest message queues,
//!   and guest raw-input table). No host HID devices, host hotkeys, or host
//!   window focus are modified.
//! - `NtUserInitializeInputDeviceInjection` rejects `POINTER_FEEDBACK_INDIRECT`
//!   (`2`) with `ERROR_NOT_SUPPORTED` (matching `CreateSyntheticPointerDevice`).
//!   Handles are released via `NtUserRemoveInjectionDevice` /
//!   `DestroySyntheticPointerDevice`.
//! - `NtUserInjectDeviceInput` validates `(page, usage)` and `[logicalMinimum,
//!   logicalMaximum]` against the device's declared `USAGE_PROPERTIES` and
//!   delivers serialized `INPUT_INJECTION_VALUE` payloads as `RIM_TYPEHID`
//!   `WM_INPUT` records to matching `RegisterRawInputDevices` listeners.
//! - `NtUserShellRegisterHotKey` with a distinct `target_hwnd != hwnd` tracks
//!   its registration in the guest shell-hotkey table (auto-pruned on owner or
//!   target window destruction or owner thread exit); `UnregisterHotKey` covers
//!   entries where `target_hwnd` is null or equal to `hwnd`.
//! - `NtUserGetPointerProprietaryId` derives a deterministic RFC 4122 v4-tagged
//!   16-byte GUID per guest synthetic pointer device `(source, kind)` for active
//!   32-bit pointer IDs on the calling thread.
//!
//! # Audited candidates intentionally left unimplemented (unverified / inert)
//! - `NtUserRegisterPointerInputTarget`: conflicting Win8 3-arg (`drsyscall`)
//!   vs Win10/11 4-arg (`phnt` with unnamed `LONG_PTR Param2` ahead of
//!   `PointerType`) ABI; uncorroborated across public headers.
//! - `NtUserDelegateInput` / `NtUserUndelegateInput`: `phnt` marks `Param2`,
//!   `Param3`, and `AdditionalParameter` semantics unverified, Wine marks the
//!   prototype undocumented, and `user32::input::delegation` has no verified
//!   non-null contract (exposing it here would be failure-only or guessed).
//! - `NtUserHandleDelegatedInput` / `NtUserDelegateCapturePointers`: opaque
//!   48-byte buffer / uncorroborated capture-delegation parameter order.
//! - `NtUserCreateSyntheticPointerDevice2` / `NtUserInitializePointerDeviceInjection*`:
//!   kernel `PointerDeviceInfo` / `DeviceData` schema is unconfirmed in `phnt`.
//! - `NtUserCreatePalmRejectionDelayZone` / `NtUserDestroyPalmRejectionDelayZone`:
//!   requires unimplemented `NtCreateCompositionInputSink` visual sink handles.
//! - `NtUserInternalToUnicode` / `NtUserLoadKeyboardLayoutEx` /
//!   `NtUserPostKeyboardInputMessage`: undocumented private parameters/layouts.

use crate::types::*;
use crate::user32::input;

/// Initializes a guest-local synthetic HID input injection device
/// (`phnt/include/ntuser.h`, Microsoft Learn `USAGE_PROPERTIES`).
pub unsafe extern "win64" fn NtUserInitializeInputDeviceInjection(
    page: u16,
    ca_usage: u16,
    usages: *const u8,
    c_usages: u32,
    monitor: HANDLE,
    visual_mode: u32,
    device: *mut HANDLE,
) -> BOOL {
    input::ext::initialize_input_device_injection(
        page,
        ca_usage,
        usages.cast::<input::ext::UsageProperties>(),
        c_usages,
        monitor,
        visual_mode,
        device,
    )
}

/// Injects `INPUT_INJECTION_VALUE` packets into an initialized guest-local
/// synthetic input device (`phnt/include/ntuser.h`, Microsoft Learn
/// `INPUT_INJECTION_VALUE`).
pub unsafe extern "win64" fn NtUserInjectDeviceInput(
    device: HANDLE,
    values: *const u8,
    count: u32,
) -> BOOL {
    input::ext::inject_device_input(
        device,
        values.cast::<input::ext::InputInjectionValue>(),
        count,
    )
}

/// Designates a live guest window to receive raw mouse (`WM_INPUT`, `(1, 2)`)
/// packets (`phnt/include/ntuser.h`).
pub unsafe extern "win64" fn NtUserMarkWindowForRawMouse(hwnd: HWND) -> NTSTATUS {
    input::mark_window_for_raw_mouse(hwnd as usize)
}

/// Registers a guest-local shell hot key with optional alternate recipient
/// window (`phnt/include/ntuser.h`, Wine `user32.spec` #2671).
pub unsafe extern "win64" fn NtUserShellRegisterHotKey(
    hwnd: HWND,
    id: i32,
    modifiers: i32,
    vk: u32,
    target_hwnd: HWND,
) -> BOOL {
    input::ext::shell_register_hotkey(hwnd, id, modifiers, vk, target_hwnd)
}

/// Enables or disables per-window modern-app keyboard interception on a
/// thread-owned guest window (`phnt/include/ntuser.h` Win11 promotion of
/// `SFI_ENABLEMODERNAPPWINDOWKEYBOARDINTERCEPT`, Wine `user32.spec` #2584).
pub unsafe extern "win64" fn NtUserEnableModernAppWindowKeyboardIntercept(
    hwnd: HWND,
    enable: BOOL,
) -> BOOL {
    input::ext::enable_modern_app_keyboard_intercept(hwnd, enable)
}

/// Promotes an active guest pointer contact (`2..=65535`) on the calling
/// thread to a synthesized guest mouse message (`phnt/include/ntuser.h`,
/// Dr. Memory, Wine `user32.spec` #2508).
pub unsafe extern "win64" fn NtUserPromotePointer(pointer_id: u32, flags: u32) -> BOOL {
    input::promote_pointer(pointer_id, flags)
}

/// Retrieves a deterministic 16-byte proprietary GUID for an active 32-bit
/// `pointer_id` on the calling thread (`phnt/include/ntuser.h`).
pub unsafe extern "win64" fn NtUserGetPointerProprietaryId(
    pointer_id: u32,
    proprietary_id: *mut [u8; 16],
) -> BOOL {
    input::pointer_proprietary_id(pointer_id, proprietary_id)
}

/// Activates a live top-level guest window as the guest foreground window via
/// brokered foreground activation (`phnt/include/ntuser.h`, Dr. Memory,
/// Wine `user32.spec` #2522).
pub unsafe extern "win64" fn NtUserSetBrokeredForeground(hwnd: HWND) -> BOOL {
    input::set_brokered_foreground(hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{
        class, e, input, message, misc as u32_misc, monitor, window, wm, ws, MSG,
        WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ptr::{null, null_mut};

    const STATUS_SUCCESS: NTSTATUS = 0;
    const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;
    const ERROR_NO_DATA: u32 = 232;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERUP: u32 = 0x0247;
    const PT_TOUCH: u32 = 2;
    const PT_PEN: u32 = 3;
    const POINTER_FEEDBACK_NONE: u32 = 3;
    const POINTER_FEEDBACK_INDIRECT: u32 = 2;
    const RID_INPUT: u32 = 0x1000_0003;
    const RIM_TYPEMOUSE: u32 = 0;
    const RIM_TYPEHID: u32 = 2;
    const RIDEV_REMOVE: u32 = 0x0000_0001;
    const RIDEV_INPUTSINK: u32 = 0x0000_0100;
    const MOD_CONTROL: i32 = 0x0002;
    const MOD_ALT: i32 = 0x0001;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str, style: u32, parent: HWND, x: i32, y: i32) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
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
        let h = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            x,
            y,
            240,
            180,
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        (h, cls)
    }

    unsafe fn drain_queue(hwnd: HWND) {
        let mut msg = MSG::default();
        // An invalid region keeps producing WM_PAINT until it is validated.
        for kind in [wm::INPUT, wm::KEYDOWN, wm::KEYUP, wm::HOTKEY] {
            while message::PeekMessageW(&mut msg, hwnd, kind, kind, message::PM_REMOVE) != FALSE {}
        }
    }

    fn build_touch_pti(id: u32, x: i32, y: i32, flags: u32) -> [u8; 152] {
        let mut buf = [0u8; 152];
        buf[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[8..12].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[12..16].copy_from_slice(&id.to_le_bytes());
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        buf[108..112].copy_from_slice(&7u32.to_le_bytes()); // touchMask
        buf[112..116].copy_from_slice(&(x - 2).to_le_bytes());
        buf[116..120].copy_from_slice(&(y - 2).to_le_bytes());
        buf[120..124].copy_from_slice(&(x + 2).to_le_bytes());
        buf[124..128].copy_from_slice(&(y + 2).to_le_bytes());
        buf[144..148].copy_from_slice(&90u32.to_le_bytes()); // orientation
        buf[148..152].copy_from_slice(&512u32.to_le_bytes()); // pressure
        buf
    }

    fn build_pen_pti(x: i32, y: i32, flags: u32) -> [u8; 152] {
        let mut buf = [0u8; 152];
        buf[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        buf[108..112].copy_from_slice(&1u32.to_le_bytes()); // PEN_MASK_PRESSURE
        buf[112..116].copy_from_slice(&512u32.to_le_bytes()); // pressure
        buf
    }

    #[test]
    fn input_device_injection_delivers_raw_hid_and_tears_down() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (hwnd, cls) = make_window("im_inj_wnd", ws::POPUP | ws::VISIBLE, null_mut(), 10, 10);
            let hmon = monitor::MonitorFromPoint(10u64 | (10u64 << 32), 1) as HANDLE;
            let mut dev: HANDLE = null_mut();
            let prop = input::ext::UsageProperties {
                level: 1,
                page: 0x01,
                usage: 0x30,
                logical_minimum: -100,
                logical_maximum: 100,
                unit: 0,
                exponent: 0,
                count: 1,
                physical_minimum: -100,
                physical_maximum: 100,
            };

            // Negative initialization checks
            assert_eq!(
                NtUserInitializeInputDeviceInjection(0, 2, (&raw const prop).cast(), 1, null_mut(), POINTER_FEEDBACK_NONE, &mut dev),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                NtUserInitializeInputDeviceInjection(1, 2, null(), 1, null_mut(), POINTER_FEEDBACK_NONE, &mut dev),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                NtUserInitializeInputDeviceInjection(1, 2, (&raw const prop).cast(), 1, null_mut(), POINTER_FEEDBACK_INDIRECT, &mut dev),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
            assert_eq!(
                NtUserInitializeInputDeviceInjection(1, 2, (&raw const prop).cast(), 1, 0xDEADusize as HANDLE, POINTER_FEEDBACK_NONE, &mut dev),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_MONITOR_HANDLE);

            // Unaligned input USAGE_PROPERTIES and unaligned output HANDLE
            let mut raw_prop = [0u8; 40];
            raw_prop.as_mut_ptr().add(1).cast::<input::ext::UsageProperties>().write_unaligned(prop);
            let mut raw_dev = [0u8; 16];
            let unaligned_dev = raw_dev.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                NtUserInitializeInputDeviceInjection(
                    0x01,
                    0x02,
                    raw_prop.as_ptr().add(1),
                    1,
                    hmon,
                    POINTER_FEEDBACK_NONE,
                    unaligned_dev,
                ),
                TRUE
            );
            dev = unaligned_dev.read_unaligned();
            assert!(!dev.is_null());

            // Subscribe raw listener for (1, 2) on hwnd (no host HID backend started for (1, 2))
            let rid = input::RAWINPUTDEVICE {
                usage_page: 1,
                usage: 2,
                flags: RIDEV_INPUTSINK,
                target: hwnd as usize,
            };
            assert_eq!(
                input::RegisterRawInputDevices(&rid, 1, std::mem::size_of::<input::RAWINPUTDEVICE>() as u32),
                TRUE
            );
            drain_queue(hwnd);

            // Negative injection checks: null handle, undeclared usage, out-of-range value
            let bad_usage = input::ext::InputInjectionValue { page: 0x01, usage: 0x31, value: 5, index: 0 };
            assert_eq!(NtUserInjectDeviceInput(null_mut(), (&raw const bad_usage).cast(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(NtUserInjectDeviceInput(dev, (&raw const bad_usage).cast(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let out_of_range = input::ext::InputInjectionValue { page: 0x01, usage: 0x30, value: 500, index: 0 };
            assert_eq!(NtUserInjectDeviceInput(dev, (&raw const out_of_range).cast(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Positive unaligned injection delivers real WM_INPUT (RIM_TYPEHID)
            let good = input::ext::InputInjectionValue { page: 0x01, usage: 0x30, value: -42, index: 3 };
            let mut raw_val = [0u8; 20];
            raw_val.as_mut_ptr().add(1).cast::<input::ext::InputInjectionValue>().write_unaligned(good);
            assert_eq!(NtUserInjectDeviceInput(dev, raw_val.as_ptr().add(1), 1), TRUE);

            let mut msg = MSG::default();
            assert_eq!(message::PeekMessageW(&mut msg, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            let mut sz = 0u32;
            assert_eq!(input::GetRawInputData(msg.lparam as usize, RID_INPUT, null_mut(), &mut sz, 24), 0);
            assert_eq!(sz, 24 + 8 + 12);
            let mut pkt = vec![0u8; sz as usize];
            assert_eq!(input::GetRawInputData(msg.lparam as usize, RID_INPUT, pkt.as_mut_ptr(), &mut sz, 24), sz);
            assert_eq!(u32::from_le_bytes(pkt[0..4].try_into().unwrap()), RIM_TYPEHID);
            assert_eq!(usize::from_le_bytes(pkt[8..16].try_into().unwrap()), dev as usize);
            assert_eq!(u32::from_le_bytes(pkt[24..28].try_into().unwrap()), 12);
            assert_eq!(u32::from_le_bytes(pkt[28..32].try_into().unwrap()), 1);
            assert_eq!(i32::from_le_bytes(pkt[36..40].try_into().unwrap()), -42);

            // Destroy via DestroySyntheticPointerDevice; subsequent injection must fail
            input::DestroySyntheticPointerDevice(dev as usize);
            assert_eq!(NtUserInjectDeviceInput(dev, raw_val.as_ptr().add(1), 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            let rid_rem = input::RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_REMOVE, target: 0 };
            let _ = input::RegisterRawInputDevices(&rid_rem, 1, std::mem::size_of::<input::RAWINPUTDEVICE>() as u32);
            let _ = window::DestroyWindow(hwnd);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn mark_window_for_raw_mouse_registers_and_delivers_raw_packets() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            assert_eq!(NtUserMarkWindowForRawMouse(null_mut()), STATUS_INVALID_HANDLE);
            assert_eq!(NtUserMarkWindowForRawMouse(window::DESKTOP_HWND as HWND), STATUS_INVALID_HANDLE);
            assert_eq!(NtUserMarkWindowForRawMouse(0xDEADusize as HWND), STATUS_INVALID_HANDLE);

            let (hwnd, cls) = make_window("im_rawmouse_wnd", ws::POPUP | ws::VISIBLE, null_mut(), 20, 20);
            assert_eq!(NtUserSetBrokeredForeground(hwnd), TRUE);
            assert_eq!(NtUserMarkWindowForRawMouse(hwnd), STATUS_SUCCESS);

            let mut count = 0u32;
            let rid_sz = std::mem::size_of::<input::RAWINPUTDEVICE>() as u32;
            let _ = input::GetRegisteredRawInputDevices(null_mut(), &mut count, rid_sz);
            assert!(count >= 1);
            let mut devs = vec![
                input::RAWINPUTDEVICE { usage_page: 0, usage: 0, flags: 0, target: 0 };
                count as usize
            ];
            let got = input::GetRegisteredRawInputDevices(devs.as_mut_ptr(), &mut count, rid_sz);
            assert!(got >= 1);
            assert!(devs[..got as usize]
                .iter()
                .any(|d| d.usage_page == 1 && d.usage == 2 && d.target == hwnd as usize));

            drain_queue(hwnd);
            assert!(input::inject::mouse(11, -7, 0, 1 /* MOUSEEVENTF_MOVE */, 0, 0));

            let mut msg = MSG::default();
            assert_eq!(message::PeekMessageW(&mut msg, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE), TRUE);
            let mut sz = 64u32;
            let mut pkt = [0u8; 64];
            let read = input::GetRawInputData(msg.lparam as usize, RID_INPUT, pkt.as_mut_ptr(), &mut sz, 24);
            assert_eq!(read, 48);
            assert_eq!(u32::from_le_bytes(pkt[0..4].try_into().unwrap()), RIM_TYPEMOUSE);
            assert_eq!(i32::from_le_bytes(pkt[36..40].try_into().unwrap()), 11);
            assert_eq!(i32::from_le_bytes(pkt[40..44].try_into().unwrap()), -7);

            let rid_rem = input::RAWINPUTDEVICE { usage_page: 1, usage: 2, flags: RIDEV_REMOVE, target: 0 };
            let _ = input::RegisterRawInputDevices(&rid_rem, 1, rid_sz);
            let _ = window::DestroyWindow(hwnd);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn shell_hotkey_and_keyboard_intercept_interact_observably() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (owner, cls1) = make_window("im_hk_owner", ws::POPUP | ws::VISIBLE, null_mut(), 10, 10);
            let (target, cls2) = make_window("im_hk_target", ws::POPUP | ws::VISIBLE, null_mut(), 30, 30);

            // Negative checks
            assert_eq!(NtUserShellRegisterHotKey(owner, 1, MOD_CONTROL, 0, target), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserShellRegisterHotKey(owner, 1, 0x1000, b'K' as u32, target), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserShellRegisterHotKey(0xDEADusize as HWND, 1, MOD_CONTROL, b'K' as u32, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserShellRegisterHotKey(owner, 1, MOD_CONTROL, b'K' as u32, 0xDEADusize as HWND), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            assert_eq!(NtUserEnableModernAppWindowKeyboardIntercept(null_mut(), TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserEnableModernAppWindowKeyboardIntercept(window::DESKTOP_HWND as HWND, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // Cross-thread rejection for keyboard intercept
            let owner_raw = owner as usize;
            let cross_res = std::thread::spawn(move || {
                let r = NtUserEnableModernAppWindowKeyboardIntercept(owner_raw as HWND, TRUE);
                (r, crate::teb::last_error())
            })
            .join()
            .unwrap();
            assert_eq!(cross_res, (FALSE, err::ERROR_ACCESS_DENIED));

            // Register shell-routed hotkey Ctrl+Alt+F9 -> target
            assert_eq!(NtUserShellRegisterHotKey(owner, 77, MOD_CONTROL | MOD_ALT, 0x78 /* VK_F9 */, target), TRUE);
            // Duplicate (mods, vk) rejected
            assert_eq!(NtUserShellRegisterHotKey(owner, 78, MOD_CONTROL | MOD_ALT, 0x78, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::HOTKEY_ALREADY_REGISTERED);

            let _ = input::SetFocus(owner);
            drain_queue(owner);
            drain_queue(target);

            // Press Ctrl+Alt+F9 without intercept: WM_HOTKEY delivered to target
            assert!(input::inject::keyboard(0x11 /* VK_CONTROL */, 0, 0, 0, 0));
            assert!(input::inject::keyboard(0x12 /* VK_MENU */, 0, 0, 0, 0));
            assert!(input::inject::keyboard(0x78 /* VK_F9 */, 0, 0, 0, 0));
            assert!(input::inject::keyboard(0x78, 0, 2 /* KEYUP */, 0, 0));

            let mut msg = MSG::default();
            assert_eq!(message::PeekMessageW(&mut msg, target, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE), TRUE);
            assert_eq!(msg.wparam, 77);
            assert_eq!(msg.lparam as u32, ((MOD_CONTROL | MOD_ALT) as u32) | (0x78u32 << 16));

            // Enable modern-app keyboard intercept on focused owner: hotkey is bypassed, WM_KEYDOWN delivered to owner
            assert_eq!(NtUserEnableModernAppWindowKeyboardIntercept(owner, TRUE), TRUE);
            drain_queue(owner);
            drain_queue(target);
            assert!(input::inject::keyboard(0x78 /* VK_F9 */, 0, 0, 0, 0));
            assert!(input::inject::keyboard(0x78, 0, 2 /* KEYUP */, 0, 0));
            assert_eq!(message::PeekMessageW(&mut msg, target, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE), FALSE);
            assert_eq!(message::PeekMessageW(&mut msg, owner, wm::KEYDOWN, wm::KEYDOWN, message::PM_REMOVE), TRUE);
            assert_eq!(msg.wparam, 0x78);

            // Disable intercept: WM_HOTKEY resumes immediately
            assert_eq!(NtUserEnableModernAppWindowKeyboardIntercept(owner, FALSE), TRUE);
            drain_queue(owner);
            drain_queue(target);
            assert!(input::inject::keyboard(0x78 /* VK_F9 */, 0, 0, 0, 0));
            assert!(input::inject::keyboard(0x78, 0, 2 /* KEYUP */, 0, 0));
            assert_eq!(message::PeekMessageW(&mut msg, target, wm::HOTKEY, wm::HOTKEY, message::PM_REMOVE), TRUE);
            assert_eq!(msg.wparam, 77);

            // Release modifiers
            assert!(input::inject::keyboard(0x12, 0, 2, 0, 0));
            assert!(input::inject::keyboard(0x11, 0, 2, 0, 0));

            // Same-window shell hotkey delegates to standard RegisterHotKey and unregisters via UnregisterHotKey
            assert_eq!(NtUserShellRegisterHotKey(owner, 91, MOD_CONTROL, 0x79 /* VK_F10 */, null_mut()), TRUE);
            assert_eq!(u32_misc::UnregisterHotKey(owner, 91), TRUE);

            let _ = window::DestroyWindow(target);
            let _ = window::DestroyWindow(owner);
            let _ = class::UnregisterClassW(cls2.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(cls1.as_ptr(), null_mut());
        }
    }

    #[test]
    fn promote_pointer_and_proprietary_id_track_live_pointer_frames() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (hwnd, cls) = make_window("im_ptr_wnd", ws::POPUP | ws::VISIBLE, null_mut(), 20, 20);

            // Negative checks without active pointer frame
            assert_eq!(NtUserPromotePointer(0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserPromotePointer(1, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserPromotePointer(65536, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserPromotePointer(2, 0x0100_0000), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserPromotePointer(42, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            assert_eq!(NtUserGetPointerProprietaryId(2, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            let mut sentinel = [0xA5u8; 16];
            assert_eq!(NtUserGetPointerProprietaryId(0, &mut sentinel), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_DATA);
            assert_eq!(sentinel, [0xA5u8; 16]);
            assert_eq!(NtUserGetPointerProprietaryId(99, &mut sentinel), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_DATA);
            assert_eq!(sentinel, [0xA5u8; 16]);

            // Create two distinct synthetic pointer devices and inject onto hwnd
            let dev1 = input::CreateSyntheticPointerDevice(PT_TOUCH, 2, POINTER_FEEDBACK_NONE);
            let dev2 = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert!(dev1 != 0 && dev2 != 0);

            let screen = u32_misc::virtual_screen();
            let sx = 60 - screen.left;
            let sy = 70 - screen.top;
            let pti_down = build_touch_pti(1, sx, sy, 0x10006 /* DOWN | IN_RANGE | IN_CONTACT */);
            assert_eq!(input::InjectSyntheticPointerInput(dev1, pti_down.as_ptr(), 1), TRUE);

            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pid = (msg.wparam & 0xFFFF) as u32;
            assert!((2..=65535).contains(&pid));

            // Full 32-bit pointer ID check: pid | 0x10000 must NOT alias pid
            assert_eq!(NtUserGetPointerProprietaryId(pid | 0x0001_0000, &mut sentinel), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_DATA);
            assert_eq!(sentinel, [0xA5u8; 16]);

            // Unaligned GUID output succeeds deterministically
            let mut raw_guid = [0u8; 24];
            let uguid = raw_guid.as_mut_ptr().add(1).cast::<[u8; 16]>();
            assert_eq!(NtUserGetPointerProprietaryId(pid, uguid), TRUE);
            let g1 = uguid.read_unaligned();
            assert_ne!(g1, [0u8; 16]);
            let mut g1_again = [0u8; 16];
            assert_eq!(NtUserGetPointerProprietaryId(pid, &mut g1_again), TRUE);
            assert_eq!(g1, g1_again);

            // Promote active pointer contact to synthesized WM_LBUTTONDOWN
            assert_eq!(NtUserPromotePointer(pid, 0), TRUE);
            let mut mmsg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut mmsg, hwnd, wm::LBUTTONDOWN, wm::LBUTTONDOWN, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(mmsg.hwnd, hwnd as usize);
            assert_eq!((message::GetMessageExtraInfo() as usize) & 0xFFFF_FF00, 0xFF51_5700);

            // Lift touch contact cleanly
            let pti_up = build_touch_pti(1, sx, sy, 0x40000 /* UP */);
            assert_eq!(input::InjectSyntheticPointerInput(dev1, pti_up.as_ptr(), 1), TRUE);
            let _ = message::PeekMessageW(&mut msg, hwnd, WM_POINTERUP, WM_POINTERUP, message::PM_REMOVE);

            // Second distinct device (pen) yields a distinct proprietary GUID
            let pen_down = build_pen_pti(sx, sy, 0x10006);
            assert_eq!(input::InjectSyntheticPointerInput(dev2, pen_down.as_ptr(), 1), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pid2 = (msg.wparam & 0xFFFF) as u32;
            let mut g2 = [0u8; 16];
            assert_eq!(NtUserGetPointerProprietaryId(pid2, &mut g2), TRUE);
            assert_ne!(g2, [0u8; 16]);
            assert_ne!(g1, g2);
            let pen_up = build_pen_pti(sx, sy, 0x40000);
            assert_eq!(input::InjectSyntheticPointerInput(dev2, pen_up.as_ptr(), 1), TRUE);
            let _ = message::PeekMessageW(&mut msg, hwnd, WM_POINTERUP, WM_POINTERUP, message::PM_REMOVE);

            input::DestroySyntheticPointerDevice(dev1);
            input::DestroySyntheticPointerDevice(dev2);
            let _ = window::DestroyWindow(hwnd);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn brokered_foreground_activates_despite_foreground_lock() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (w1, c1) = make_window("im_fg_1", ws::POPUP | ws::VISIBLE, null_mut(), 10, 10);
            let (w2, c2) = make_window("im_fg_2", ws::POPUP | ws::VISIBLE, null_mut(), 40, 40);
            let (child, c3) = make_window("im_fg_child", ws::CHILD | ws::VISIBLE, w1, 0, 0);

            // Negative checks
            assert_eq!(NtUserSetBrokeredForeground(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserSetBrokeredForeground(window::DESKTOP_HWND as HWND), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserSetBrokeredForeground(child), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            // Activate w1, lock foreground so normal SetForegroundWindow(w2) fails,
            // then brokered foreground still activates w2.
            assert_eq!(NtUserSetBrokeredForeground(w1), TRUE);
            assert_eq!(input::GetForegroundWindow(), w1);
            assert_eq!(input::LockSetForegroundWindow(1 /* LSFW_LOCK */), TRUE);
            assert_eq!(input::SetForegroundWindow(w2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(NtUserSetBrokeredForeground(w2), TRUE);
            assert_eq!(input::GetForegroundWindow(), w2);

            let _ = window::DestroyWindow(child);
            let _ = window::DestroyWindow(w2);
            let _ = window::DestroyWindow(w1);
            let _ = class::UnregisterClassW(c3.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(c2.as_ptr(), null_mut());
            let _ = class::UnregisterClassW(c1.as_ptr(), null_mut());
        }
    }
}
