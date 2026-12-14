//! Verified guest-local Win64 `win32u.dll` synthetic pointer device creation
//! and pointer device injection initialization syscalls (`win32u::touch73`).
//!
//! # Implemented exports (3 `win32u.dll` syscalls)
//! - `win32u!NtUserCreateSyntheticPointerDevice2(info: *const u8, device: *mut HANDLE) -> BOOL`:
//!   validates the 40-byte (`0x28`) `POINTER_DEVICE_INFO` input descriptor
//!   (pointer type, max contacts, visual feedback mode, optional `HMONITOR`,
//!   custom-dimension fields, and flags), creates a guest-local synthetic
//!   pointer device via `user32::input::CreateSyntheticPointerDevice`, and
//!   writes the resulting `HANDLE` with checked unaligned guest I/O.
//! - `win32u!NtUserInitializePointerDeviceInjection(pointer_type: u32, max_count: u32, monitor: HANDLE, visual_mode: u32, device: *mut HANDLE) -> BOOL`:
//!   delegates to `NtUserInitializePointerDeviceInjectionEx` with `flags = 0`.
//! - `win32u!NtUserInitializePointerDeviceInjectionEx(pointer_type: u32, max_count: u32, monitor: HANDLE, visual_mode: u32, flags: u32, device: *mut HANDLE) -> BOOL`:
//!   validates `PT_TOUCH` (`1..=256`) / `PT_PEN` (`1`), `visual_mode` (`1..=3`),
//!   and optional `HMONITOR`, creates a guest-local synthetic pointer device
//!   via `user32::input::CreateSyntheticPointerDevice`, and writes the
//!   resulting `HANDLE` with checked unaligned guest I/O.
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `win32kbase.sys`
//! (`ImageBase 0x1c0000000`), `user32.dll` (`ImageBase 0x180000000`),
//! `win32kfull.sys` (`ImageBase 0x1c0000000`), and Windows 10 x64
//! `win32kbase.sys` (`ImageBase 0x1c0000000`) plus `db/wine12_exports.tsv`:
//! - `win32kbase.sys!NtUserCreateSyntheticPointerDevice2`
//!   (`0x1c01d2940..0x1c01d3613`, helper `0x1c01fc2c8`, monitor validator
//!   `0x1c0030d30`, SEH scopes `0x1c01d2b2d..0x1c01d2b7e` filter `0x1c0255668`
//!   -> `0x1c01d3544..0x1c01d35d4` and `0x1c01d339e..0x1c01d33cd` filter
//!   `0x1c02556a0` -> `0x1c01024c4` -> `0x1c01d33cd`), corroborated by
//!   `user32.dll!CreateSyntheticPointerDevice` (`0x18008d740`) and
//!   `user32.dll!InitializePointerDeviceInjection` (`0x18006e640`):
//!   - 2 arguments `(const POINTER_DEVICE_INFO *info /* %rcx */, HANDLE *device /* %rdx */) -> BOOL`.
//!   - Reads 40 (`0x28`) bytes from `info` under SEH scope 0 (`movups` at
//!     `+0x00`/`+0x10`, `movsd` at `+0x20`). Any read fault (`NULL`, unmapped,
//!     `PAGE_NOACCESS`) transfers to `0x1c01d35d4` and fails with
//!     `ERROR_INVALID_PARAMETER` (`87`).
//!   - Input 40-byte layout:
//!     - `+0x00` (`u32`): `pointerType` (`2 = PT_TOUCH`, `3 = PT_PEN`, `5 = PT_TOUCHPAD`)
//!     - `+0x04` (`u32`): `maxCount` (`1..=256` for `PT_TOUCH`, `1` for `PT_PEN`, `1..=5` for `PT_TOUCHPAD`)
//!     - `+0x08` (`u32`): `visualMode` (`1..=3` for `PT_TOUCH`/`PT_PEN`, `3` for `PT_TOUCHPAD`)
//!     - `+0x0c` (`u32`): reserved/padding (ignored)
//!     - `+0x10` (`u64`): `hMonitor` (optional for `PT_TOUCH`/`PT_PEN`, validated via `0x1c0030d30` -> `ERROR_INVALID_MONITOR_HANDLE = 0x5b5`; must be `0` for `PT_TOUCHPAD`)
//!     - `+0x18` (`u32`), `+0x1c` (`u32`): custom surface `width`/`height` (both must be non-zero iff `flags & 1 != 0`, and both must be zero iff `flags & 1 == 0`)
//!     - `+0x20` (`u32`): `flags` (allowed mask `0x1` for `PT_TOUCH`/`PT_PEN`, `0x3` for `PT_TOUCHPAD`)
//!     - `+0x24` (`u32`): trailing padding (ignored)
//!   - Writes 8-byte `HANDLE` to `*device` under SEH scope 1 (`0x1c01d339e..0x1c01d33cd`).
//!     Any write fault (`NULL`, unmapped, `PAGE_READONLY`) sets
//!     `ERROR_NOACCESS` (`998`, via `RtlNtStatusToDosError(STATUS_ACCESS_VIOLATION)`),
//!     tears down the created handle via `NtUserRemoveInjectionDevice`
//!     (`0x1c01d35eb`), and returns `FALSE`. Preserves `LastError` on success.
//! - `win32kbase.sys!NtUserInitializePointerDeviceInjection` (Win10 RVA
//!   `0x0fba90..0x0fbaad`, 5 args) and
//!   `win32kbase.sys!NtUserInitializePointerDeviceInjectionEx` (Win10 RVA
//!   `0x0fbac0..0x0fbbf2`, 6 args, monitor validator `0x04bd34` -> `0x5b5`,
//!   SEH scope `0x0fbb87..0x0fbbb7` filter `0x0fbbf2` -> `0x0fbbb7`),
//!   corroborated by Win11 `user32.dll!InitializePointerDeviceInjection`
//!   (`0x18006e640`) and `InitializePointerDeviceInjectionEx` (`0x18008d7a0`):
//!   - `NtUserInitializePointerDeviceInjection(pointerType, maxCount, hMonitor, visualMode, outDevice)`
//!     forwards directly to `NtUserInitializePointerDeviceInjectionEx(..., 0, outDevice)`.
//!   - Accepts `PT_TOUCH` (`1..=256`) and `PT_PEN` (`1`) only (rejects
//!     `PT_TOUCHPAD` and other types with `ERROR_INVALID_PARAMETER`),
//!     `visualMode` in `1..=3`, and optional `hMonitor` (validated ->
//!     `ERROR_INVALID_MONITOR_HANDLE = 0x5b5`). Writes 8-byte `*outDevice`
//!     under SEH (`ERROR_NOACCESS` and cleanup on fault; preserves `LastError`
//!     on success).
//!
//! # Documented limits
//! - Strictly guest-local via existing `user32::input::CreateSyntheticPointerDevice`.
//!   Returned handles participate in `NtUserInjectPointerInput` /
//!   `InjectSyntheticPointerInput`, `GetPointerDevices`,
//!   `GetPointerDeviceProperties`, `RegisterPointerDeviceNotifications`, and
//!   `NtUserRemoveInjectionDevice` / `DestroySyntheticPointerDevice`. Never
//!   touches host HID or native OS input services.
//! - `POINTER_FEEDBACK_INDIRECT` (`2`), `PT_TOUCHPAD` (`5`), and custom
//!   physical-surface dimensions (`flags & 1 != 0`) are validated against their
//!   exact Win11 parameter contracts first and then return `FALSE` with
//!   `ERROR_NOT_SUPPORTED` (`50`), because the guest pointer injection path
//!   supports `PT_TOUCH` and `PT_PEN` on the guest virtual screen without
//!   indirect contact visualization or custom HID physical range overrides.
//!
//! # Audited remaining injection syscalls intentionally left untouched
//! - `NtUserInitializeGenericHidInjection` (`win32kbase.sys` `0x1c0190760`,
//!   helper `0x1c01bbbd4`) & `NtUserInjectGenericHidInput` (`0x1c00e8de0`):
//!   requires raw USB HID Report Descriptor parsing
//!   (`HIDPARSE.SYS!HidP_GetCollectionDescription` / `HidP_GetUsageValue`) and
//!   teardown integration in `NtUserRemoveInjectionDevice` /
//!   `DestroySyntheticPointerDevice` outside this module.
//! - `NtUserInjectGesture` (`win32kfull.sys` `0x1c02a1d80`, helpers
//!   `0x1c0281098` / `0x1c0279d04`): allocates a kernel `HGESTUREINFO` handle
//!   and posts `WM_GESTURE (0x0119)`; the `HGESTUREINFO` packet map in
//!   `user32::input::touch::legacy` is private to `user32::input::touch`.
//! - `NtMITSynthesizeTouchInput` (`win32kbase.sys` `0x1c01d20f0`, helper
//!   `0x1c022bb7c`): gates on `IsInputThread()` (`0x1c0013b30`, MIT input
//!   thread ownership), failing with `ERROR_ACCESS_DENIED` (`5`) on all
//!   non-MIT threads; no `NtMIT*` input-thread activation syscalls exist yet.

use crate::kernel32::memory;
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use crate::user32::{e, guest, input, misc, monitor, set_error};
use std::mem::size_of;

const SYNTHETIC_POINTER_DEVICE_INFO_SIZE: usize = 0x28;
const PT_TOUCH: u32 = 2;
const PT_PEN: u32 = 3;
const PT_TOUCHPAD: u32 = 5;
const MAX_TOUCH_CONTACTS: u32 = 256;
const MAX_TOUCHPAD_CONTACTS: u32 = 5;
const POINTER_FEEDBACK_DEFAULT: u32 = 1;
const POINTER_FEEDBACK_INDIRECT: u32 = 2;
const POINTER_FEEDBACK_NONE: u32 = 3;
const SYNTHETIC_FLAG_CUSTOM_DIMENSIONS: u32 = 0x1;
const SYNTHETIC_FLAG_TOUCHPAD_MASK: u32 = 0x3;

#[inline]
fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

unsafe fn create_and_write_device(
    pointer_type: u32,
    max_count: u32,
    visual_mode: u32,
    hmonitor: usize,
    device: *mut HANDLE,
) -> BOOL {
    if visual_mode == POINTER_FEEDBACK_INDIRECT {
        return fail(e::NOT_SUPPORTED);
    }
    if device.is_null() || !guest::valid(device as usize, size_of::<HANDLE>(), true) {
        return fail(e::NOACCESS);
    }
    // Input and device properties use the full guest desktop. Only a
    // single-display desktop can also represent an explicit monitor.
    if hmonitor != 0 && crate::macos::display::monitors().len() != 1 {
        return fail(e::NOT_SUPPORTED);
    }

    let handle = input::CreateSyntheticPointerDevice(pointer_type, max_count, visual_mode);
    if handle == 0 {
        return FALSE;
    }

    if memory::write_guest_io_bytes(device.cast::<u8>(), &(handle as u64).to_le_bytes()).is_err() {
        input::DestroySyntheticPointerDevice(handle);
        return fail(e::NOACCESS);
    }
    TRUE
}

/// Creates a guest-local synthetic pointer injection device from a 40-byte
/// (`0x28`) `POINTER_DEVICE_INFO` descriptor and writes its handle to `device`
/// (`win32kbase.sys` `0x1c01d2940`).
pub unsafe extern "win64" fn NtUserCreateSyntheticPointerDevice2(
    info: *const u8,
    device: *mut HANDLE,
) -> BOOL {
    if !misc::station::on_interactive_station() {
        return fail(err::ERROR_ACCESS_DENIED);
    }

    if info.is_null()
        || !guest::valid(info as usize, SYNTHETIC_POINTER_DEVICE_INFO_SIZE, false)
    {
        return fail(e::INVALID_PARAMETER);
    }
    let mut raw = [0u8; SYNTHETIC_POINTER_DEVICE_INFO_SIZE];
    if memory::read_guest_io_bytes(info, &mut raw).is_err() {
        return fail(e::INVALID_PARAMETER);
    }

    let pointer_type = u32::from_le_bytes(raw[0x00..0x04].try_into().unwrap());
    let max_count = u32::from_le_bytes(raw[0x04..0x08].try_into().unwrap());
    let visual_mode = u32::from_le_bytes(raw[0x08..0x0c].try_into().unwrap());
    let hmonitor = u64::from_le_bytes(raw[0x10..0x18].try_into().unwrap()) as usize;
    let dim_x = u32::from_le_bytes(raw[0x18..0x1c].try_into().unwrap());
    let dim_y = u32::from_le_bytes(raw[0x1c..0x20].try_into().unwrap());
    let flags = u32::from_le_bytes(raw[0x20..0x24].try_into().unwrap());

    if (flags & SYNTHETIC_FLAG_CUSTOM_DIMENSIONS) != 0 {
        if dim_x == 0 || dim_y == 0 {
            return fail(e::INVALID_PARAMETER);
        }
    } else if dim_x != 0 || dim_y != 0 {
        return fail(e::INVALID_PARAMETER);
    }

    let allowed_flags = if pointer_type == PT_TOUCHPAD {
        SYNTHETIC_FLAG_TOUCHPAD_MASK
    } else {
        SYNTHETIC_FLAG_CUSTOM_DIMENSIONS
    };
    if (flags & !allowed_flags) != 0 {
        return fail(e::INVALID_PARAMETER);
    }

    match pointer_type {
        PT_TOUCH => {
            if !(1..=MAX_TOUCH_CONTACTS).contains(&max_count)
                || !(POINTER_FEEDBACK_DEFAULT..=POINTER_FEEDBACK_NONE).contains(&visual_mode)
            {
                return fail(e::INVALID_PARAMETER);
            }
            if hmonitor != 0 && monitor::dpi_for_monitor(hmonitor).is_none() {
                return fail(e::INVALID_MONITOR_HANDLE);
            }
        }
        PT_PEN => {
            if max_count != 1
                || !(POINTER_FEEDBACK_DEFAULT..=POINTER_FEEDBACK_NONE).contains(&visual_mode)
            {
                return fail(e::INVALID_PARAMETER);
            }
            if hmonitor != 0 && monitor::dpi_for_monitor(hmonitor).is_none() {
                return fail(e::INVALID_MONITOR_HANDLE);
            }
        }
        PT_TOUCHPAD => {
            if !(1..=MAX_TOUCHPAD_CONTACTS).contains(&max_count)
                || visual_mode != POINTER_FEEDBACK_NONE
                || hmonitor != 0
            {
                return fail(e::INVALID_PARAMETER);
            }
            return fail(e::NOT_SUPPORTED);
        }
        _ => return fail(e::INVALID_PARAMETER),
    }

    if (flags & SYNTHETIC_FLAG_CUSTOM_DIMENSIONS) != 0 {
        return fail(e::NOT_SUPPORTED);
    }

    create_and_write_device(pointer_type, max_count, visual_mode, hmonitor, device)
}

/// Initializes a guest-local synthetic pointer injection device (`PT_TOUCH` or
/// `PT_PEN`) and writes its handle to `device`
/// (`win32kbase.sys` Win10 `0x1c00fba90`, Win11 `user32.dll` `0x18006e640`).
pub unsafe extern "win64" fn NtUserInitializePointerDeviceInjection(
    pointer_type: u32,
    max_count: u32,
    hmonitor: HANDLE,
    visual_mode: u32,
    device: *mut HANDLE,
) -> BOOL {
    NtUserInitializePointerDeviceInjectionEx(
        pointer_type,
        max_count,
        hmonitor,
        visual_mode,
        0,
        device,
    )
}

/// Initializes a guest-local synthetic pointer injection device (`PT_TOUCH` or
/// `PT_PEN`) with extended flags and writes its handle to `device`
/// (`win32kbase.sys` Win10 `0x1c00fbac0`, Win11 `user32.dll` `0x18008d7a0`).
pub unsafe extern "win64" fn NtUserInitializePointerDeviceInjectionEx(
    pointer_type: u32,
    max_count: u32,
    hmonitor: HANDLE,
    visual_mode: u32,
    flags: u32,
    device: *mut HANDLE,
) -> BOOL {
    if !misc::station::on_interactive_station() {
        return fail(err::ERROR_ACCESS_DENIED);
    }

    match pointer_type {
        PT_TOUCH => {
            if !(1..=MAX_TOUCH_CONTACTS).contains(&max_count) {
                return fail(e::INVALID_PARAMETER);
            }
        }
        PT_PEN => {
            if max_count != 1 {
                return fail(e::INVALID_PARAMETER);
            }
        }
        _ => return fail(e::INVALID_PARAMETER),
    }

    if !(POINTER_FEEDBACK_DEFAULT..=POINTER_FEEDBACK_NONE).contains(&visual_mode) {
        return fail(e::INVALID_PARAMETER);
    }

    if !hmonitor.is_null() && monitor::dpi_for_monitor(hmonitor as usize).is_none() {
        return fail(e::INVALID_MONITOR_HANDLE);
    }

    if flags != 0 {
        return fail(e::NOT_SUPPORTED);
    }
    create_and_write_device(pointer_type, max_count, visual_mode, hmonitor as usize, device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::{NtUserInjectPointerInput, NtUserRemoveInjectionDevice};
    use crate::teb;
    use crate::types::HWND;
    use crate::user32::{
        class, message, window, ws, MSG, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ptr::{null, null_mut};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    const WM_POINTERDEVICECHANGE: u32 = 0x0238;
    const WM_POINTERUPDATE: u32 = 0x0245;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERUP: u32 = 0x0247;
    const WM_POINTERENTER: u32 = 0x0249;
    const WM_POINTERLEAVE: u32 = 0x024a;
    const POINTER_DEVICE_INFO_OUT_SIZE: usize = 1080;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn build_desc(
        pointer_type: u32,
        max_count: u32,
        visual_mode: u32,
        hmonitor: usize,
        dim_x: u32,
        dim_y: u32,
        flags: u32,
    ) -> [u8; SYNTHETIC_POINTER_DEVICE_INFO_SIZE] {
        let mut buf = [0u8; SYNTHETIC_POINTER_DEVICE_INFO_SIZE];
        buf[0x00..0x04].copy_from_slice(&pointer_type.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&max_count.to_le_bytes());
        buf[0x08..0x0c].copy_from_slice(&visual_mode.to_le_bytes());
        buf[0x10..0x18].copy_from_slice(&(hmonitor as u64).to_le_bytes());
        buf[0x18..0x1c].copy_from_slice(&dim_x.to_le_bytes());
        buf[0x1c..0x20].copy_from_slice(&dim_y.to_le_bytes());
        buf[0x20..0x24].copy_from_slice(&flags.to_le_bytes());
        buf
    }

    fn build_touch_pti(id: u32, x: i32, y: i32, flags: u32, pressure: u32) -> [u8; 152] {
        let mut buf = [0u8; 152];
        buf[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[8..12].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[12..16].copy_from_slice(&id.to_le_bytes());
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        buf[108..112].copy_from_slice(&7u32.to_le_bytes());
        buf[112..116].copy_from_slice(&(x - 2).to_le_bytes());
        buf[116..120].copy_from_slice(&(y - 2).to_le_bytes());
        buf[120..124].copy_from_slice(&(x + 2).to_le_bytes());
        buf[124..128].copy_from_slice(&(y + 2).to_le_bytes());
        buf[144..148].copy_from_slice(&135u32.to_le_bytes());
        buf[148..152].copy_from_slice(&pressure.to_le_bytes());
        buf
    }

    fn build_pen_pti(x: i32, y: i32, flags: u32, pressure: u32) -> [u8; 152] {
        let mut buf = [0u8; 152];
        buf[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        buf[108..112].copy_from_slice(&1u32.to_le_bytes());
        buf[112..116].copy_from_slice(&pressure.to_le_bytes());
        buf
    }

    unsafe fn make_window(name: &str) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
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
        let h = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            20,
            20,
            240,
            180,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        (h, cls)
    }

    unsafe fn pointer_device_count() -> u32 {
        let mut count = 0u32;
        assert_eq!(input::GetPointerDevices(&mut count, null_mut()), TRUE);
        count
    }

    unsafe fn pointer_devices_contains(handle: HANDLE, expected_kind: u32, expected_contacts: u16) -> bool {
        let mut count = pointer_device_count();
        if count == 0 {
            return false;
        }
        let mut buf = vec![0u8; count as usize * POINTER_DEVICE_INFO_OUT_SIZE];
        assert_eq!(input::GetPointerDevices(&mut count, buf.as_mut_ptr()), TRUE);
        (0..count as usize).any(|i| {
            let off = i * POINTER_DEVICE_INFO_OUT_SIZE;
            let h = u64::from_le_bytes(buf[off + 8..off + 16].try_into().unwrap()) as usize;
            let kind = u32::from_le_bytes(buf[off + 16..off + 20].try_into().unwrap());
            let contacts = u16::from_le_bytes(buf[off + 36..off + 38].try_into().unwrap());
            h == handle as usize && kind == expected_kind && contacts == expected_contacts
        })
    }

    #[test]
    fn create_synthetic_pointer_device2_live_touch_pen_and_teardown() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let (hwnd, cls) = make_window("touch73_cspd2_wnd");
            assert_eq!(input::RegisterPointerDeviceNotifications(hwnd, TRUE), TRUE);
            let hmon = monitor::MonitorFromPoint(40u64 | (40u64 << 32), 1);
            assert_ne!(hmon, 0);

            // Unaligned 40-byte input descriptor and unaligned output HANDLE with
            // guard bytes; caller's LastError must be preserved on success.
            let desc = build_desc(PT_TOUCH, 4, POINTER_FEEDBACK_NONE, hmon, 0, 0, 0);
            let mut raw_desc = [0xAAu8; SYNTHETIC_POINTER_DEVICE_INFO_SIZE + 2];
            raw_desc[1..1 + SYNTHETIC_POINTER_DEVICE_INFO_SIZE].copy_from_slice(&desc);
            let mut raw_dev = [0x55u8; size_of::<HANDLE>() + 2];
            set_error(0x1357);
            assert_eq!(
                NtUserCreateSyntheticPointerDevice2(
                    raw_desc.as_ptr().add(1),
                    raw_dev.as_mut_ptr().add(1).cast::<HANDLE>(),
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x1357);
            assert_eq!((raw_dev[0], raw_dev[size_of::<HANDLE>() + 1]), (0x55, 0x55));
            let touch_dev = raw_dev.as_ptr().add(1).cast::<HANDLE>().read_unaligned();
            assert!(!touch_dev.is_null());

            // Device is visible via GetPointerDevices, GetPointerDeviceProperties,
            // and WM_POINTERDEVICECHANGE (ARRIVAL).
            assert!(pointer_devices_contains(touch_dev, 3, 4));
            let mut prop_count = 0u32;
            assert_eq!(input::GetPointerDeviceProperties(touch_dev, &mut prop_count, null_mut()), TRUE);
            assert!(prop_count >= 2);
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(
                    &mut msg,
                    hwnd,
                    WM_POINTERDEVICECHANGE,
                    WM_POINTERDEVICECHANGE,
                    message::PM_REMOVE,
                ),
                TRUE
            );
            assert_eq!(msg.wparam, 1); // ARRIVAL
            assert_eq!(msg.lparam as usize, touch_dev as usize);

            // Inject live touch DOWN -> UPDATE -> UP onto hwnd and inspect frame.
            let screen = misc::virtual_screen();
            let sx = 70 - screen.left;
            let sy = 80 - screen.top;
            let pti_down = build_touch_pti(1, sx, sy, 0x10006, 640);
            assert_eq!(NtUserInjectPointerInput(touch_dev, pti_down.as_ptr(), 1), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERENTER, WM_POINTERENTER, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pid = (msg.wparam & 0xFFFF) as u32;
            let mut ti = [0u8; 144];
            assert_eq!(input::GetPointerTouchInfo(pid, ti.as_mut_ptr()), TRUE);
            assert_eq!(u64::from_le_bytes(ti[16..24].try_into().unwrap()) as usize, touch_dev as usize);
            assert_eq!(i32::from_le_bytes(ti[32..36].try_into().unwrap()), 70);
            assert_eq!(i32::from_le_bytes(ti[36..40].try_into().unwrap()), 80);
            assert_eq!(u32::from_le_bytes(ti[136..140].try_into().unwrap()), 135);
            assert_eq!(u32::from_le_bytes(ti[140..144].try_into().unwrap()), 640);

            let pti_upd = build_touch_pti(1, sx + 5, sy + 3, 0x20006, 700);
            assert_eq!(NtUserInjectPointerInput(touch_dev, pti_upd.as_ptr(), 1), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERUPDATE, WM_POINTERUPDATE, message::PM_REMOVE),
                TRUE
            );
            let pti_up = build_touch_pti(1, sx + 5, sy + 3, 0x40000, 0);
            assert_eq!(NtUserInjectPointerInput(touch_dev, pti_up.as_ptr(), 1), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERUP, WM_POINTERUP, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERLEAVE, WM_POINTERLEAVE, message::PM_REMOVE),
                TRUE
            );

            // Tear down via NtUserRemoveInjectionDevice; REMOVAL arrives and handle is retired.
            assert_eq!(NtUserRemoveInjectionDevice(touch_dev), TRUE);
            assert!(!pointer_devices_contains(touch_dev, 3, 4));
            assert_eq!(
                message::PeekMessageW(
                    &mut msg,
                    hwnd,
                    WM_POINTERDEVICECHANGE,
                    WM_POINTERDEVICECHANGE,
                    message::PM_REMOVE,
                ),
                TRUE
            );
            assert_eq!(msg.wparam, 2); // REMOVAL
            assert_eq!(msg.lparam as usize, touch_dev as usize);
            assert_eq!(NtUserInjectPointerInput(touch_dev, pti_down.as_ptr(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(NtUserRemoveInjectionDevice(touch_dev), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Pen device with hmonitor == 0 and POINTER_FEEDBACK_DEFAULT (1).
            let pen_desc = build_desc(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT, 0, 0, 0, 0);
            let mut pen_dev: HANDLE = null_mut();
            assert_eq!(NtUserCreateSyntheticPointerDevice2(pen_desc.as_ptr(), &mut pen_dev), TRUE);
            assert!(!pen_dev.is_null());
            assert!(pointer_devices_contains(pen_dev, 2, 1));
            let pen_down = build_pen_pti(sx, sy, 0x10006, 777);
            assert_eq!(NtUserInjectPointerInput(pen_dev, pen_down.as_ptr(), 1), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERENTER, WM_POINTERENTER, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pen_pid = (msg.wparam & 0xFFFF) as u32;
            let mut pi = [0u8; 120];
            assert_eq!(input::GetPointerPenInfo(pen_pid, pi.as_mut_ptr()), TRUE);
            assert_eq!(u64::from_le_bytes(pi[16..24].try_into().unwrap()) as usize, pen_dev as usize);
            assert_eq!(u32::from_le_bytes(pi[104..108].try_into().unwrap()), 777);
            let pen_up = build_pen_pti(sx, sy, 0x40000, 0);
            assert_eq!(NtUserInjectPointerInput(pen_dev, pen_up.as_ptr(), 1), TRUE);
            let _ = message::PeekMessageW(&mut msg, hwnd, WM_POINTERUP, WM_POINTERUP, message::PM_REMOVE);
            let _ = message::PeekMessageW(&mut msg, hwnd, WM_POINTERLEAVE, WM_POINTERLEAVE, message::PM_REMOVE);
            assert_eq!(NtUserRemoveInjectionDevice(pen_dev), TRUE);

            let _ = window::DestroyWindow(hwnd);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn create_synthetic_pointer_device2_negative_validation_and_limits() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let baseline = pointer_device_count();
            let hmon = monitor::MonitorFromPoint(40u64 | (40u64 << 32), 1);
            assert_ne!(hmon, 0);

            let ro_page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            let noacc_page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null() && !noacc_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            assert_eq!(memory::VirtualProtect(noacc_page, 4096, PAGE_NOACCESS, &mut old_prot), TRUE);

            let mut dev: HANDLE = 0x1234usize as HANDLE;

            // NULL and inaccessible info pointers fail with ERROR_INVALID_PARAMETER (87).
            assert_eq!(NtUserCreateSyntheticPointerDevice2(null(), &mut dev), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(dev as usize, 0x1234);
            assert_eq!(NtUserCreateSyntheticPointerDevice2(noacc_page.cast(), &mut dev), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // Invalid pointerType, maxCount, visualMode, flags, and dimension contracts.
            let invalid_cases = [
                build_desc(0, 1, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(1, 1, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(4, 1, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(6, 1, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(PT_TOUCH, 0, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(PT_TOUCH, 257, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(PT_TOUCH, 2, 0, 0, 0, 0, 0),
                build_desc(PT_TOUCH, 2, 4, 0, 0, 0, 0),
                build_desc(PT_PEN, 0, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(PT_PEN, 2, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(PT_PEN, 1, 0, 0, 0, 0, 0),
                build_desc(PT_PEN, 1, 4, 0, 0, 0, 0),
                build_desc(PT_TOUCHPAD, 0, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(PT_TOUCHPAD, 6, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(PT_TOUCHPAD, 2, POINTER_FEEDBACK_DEFAULT, 0, 0, 0, 0),
                build_desc(PT_TOUCHPAD, 2, POINTER_FEEDBACK_NONE, hmon, 0, 0, 0),
                build_desc(PT_TOUCH, 2, POINTER_FEEDBACK_NONE, 0, 100, 0, 0),
                build_desc(PT_TOUCH, 2, POINTER_FEEDBACK_NONE, 0, 0, 100, 0),
                build_desc(PT_TOUCH, 2, POINTER_FEEDBACK_NONE, 0, 100, 0, 1),
                build_desc(PT_TOUCH, 2, POINTER_FEEDBACK_NONE, 0, 0, 100, 1),
                build_desc(PT_TOUCH, 2, POINTER_FEEDBACK_NONE, 0, 0, 0, 2),
                build_desc(PT_PEN, 1, POINTER_FEEDBACK_NONE, 0, 0, 0, 2),
                build_desc(PT_TOUCHPAD, 2, POINTER_FEEDBACK_NONE, 0, 0, 0, 4),
            ];
            for desc in &invalid_cases {
                assert_eq!(NtUserCreateSyntheticPointerDevice2(desc.as_ptr(), &mut dev), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            }

            // Invalid HMONITOR for PT_TOUCH / PT_PEN fails with ERROR_INVALID_MONITOR_HANDLE (1461).
            for &(kind, cnt) in &[(PT_TOUCH, 2u32), (PT_PEN, 1u32)] {
                let bad_mon = build_desc(kind, cnt, POINTER_FEEDBACK_NONE, 0xDEAD, 0, 0, 0);
                assert_eq!(NtUserCreateSyntheticPointerDevice2(bad_mon.as_ptr(), &mut dev), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_MONITOR_HANDLE);
            }

            // Validated but unsupported capabilities return ERROR_NOT_SUPPORTED (50).
            let unsupported_cases = [
                build_desc(PT_TOUCH, 2, POINTER_FEEDBACK_INDIRECT, 0, 0, 0, 0),
                build_desc(PT_PEN, 1, POINTER_FEEDBACK_INDIRECT, 0, 0, 0, 0),
                build_desc(PT_TOUCHPAD, 5, POINTER_FEEDBACK_NONE, 0, 0, 0, 0),
                build_desc(PT_TOUCHPAD, 2, POINTER_FEEDBACK_NONE, 0, 0, 0, 2),
                build_desc(PT_TOUCH, 2, POINTER_FEEDBACK_NONE, 0, 1000, 800, 1),
            ];
            for desc in &unsupported_cases {
                assert_eq!(NtUserCreateSyntheticPointerDevice2(desc.as_ptr(), &mut dev), FALSE);
                assert_eq!(teb::last_error(), e::NOT_SUPPORTED);
            }

            // Unwritable output HANDLE (NULL and PAGE_READONLY) returns ERROR_NOACCESS (998)
            // without leaking any device handle.
            let valid_desc = build_desc(PT_TOUCH, 2, POINTER_FEEDBACK_NONE, hmon, 0, 0, 0);
            assert_eq!(NtUserCreateSyntheticPointerDevice2(valid_desc.as_ptr(), null_mut()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(NtUserCreateSyntheticPointerDevice2(valid_desc.as_ptr(), ro_page.cast()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(pointer_device_count(), baseline);

            assert_eq!(memory::VirtualFree(noacc_page, 0, MEM_RELEASE), TRUE);
            assert_eq!(memory::VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn initialize_pointer_device_injection_and_ex_live_and_negative() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let baseline = pointer_device_count();
            let (hwnd, cls) = make_window("touch73_ipdi_wnd");
            let hmon = monitor::MonitorFromPoint(40u64 | (40u64 << 32), 1) as HANDLE;
            assert!(!hmon.is_null());

            let ro_page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot), TRUE);

            // Negative checks (including Win10 PT_TOUCHPAD rejection as INVALID_PARAMETER).
            let mut dev: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializePointerDeviceInjection(PT_TOUCHPAD, 2, null_mut(), POINTER_FEEDBACK_NONE, &mut dev),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                NtUserInitializePointerDeviceInjectionEx(PT_TOUCH, 0, null_mut(), POINTER_FEEDBACK_NONE, 0, &mut dev),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                NtUserInitializePointerDeviceInjectionEx(PT_TOUCH, 257, null_mut(), POINTER_FEEDBACK_NONE, 0, &mut dev),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                NtUserInitializePointerDeviceInjectionEx(PT_PEN, 2, null_mut(), POINTER_FEEDBACK_NONE, 0, &mut dev),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                NtUserInitializePointerDeviceInjection(PT_TOUCH, 2, null_mut(), 0, &mut dev),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                NtUserInitializePointerDeviceInjection(PT_TOUCH, 2, 0xDEADusize as HANDLE, POINTER_FEEDBACK_NONE, &mut dev),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_MONITOR_HANDLE);
            assert_eq!(
                NtUserInitializePointerDeviceInjectionEx(PT_TOUCH, 2, hmon, POINTER_FEEDBACK_INDIRECT, 0, &mut dev),
                FALSE
            );
            assert_eq!(teb::last_error(), e::NOT_SUPPORTED);
            assert_eq!(
                NtUserInitializePointerDeviceInjection(PT_TOUCH, 2, hmon, POINTER_FEEDBACK_NONE, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(
                NtUserInitializePointerDeviceInjectionEx(PT_PEN, 1, hmon, POINTER_FEEDBACK_NONE, 0, ro_page.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(pointer_device_count(), baseline);

            // Live NtUserInitializePointerDeviceInjection (touch, unaligned output).
            let mut raw_touch_dev = [0x66u8; size_of::<HANDLE>() + 2];
            set_error(0x2468);
            assert_eq!(
                NtUserInitializePointerDeviceInjection(
                    PT_TOUCH,
                    3,
                    hmon,
                    POINTER_FEEDBACK_NONE,
                    raw_touch_dev.as_mut_ptr().add(1).cast::<HANDLE>(),
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x2468);
            assert_eq!((raw_touch_dev[0], raw_touch_dev[size_of::<HANDLE>() + 1]), (0x66, 0x66));
            let touch_dev = raw_touch_dev.as_ptr().add(1).cast::<HANDLE>().read_unaligned();
            assert!(!touch_dev.is_null());
            assert!(pointer_devices_contains(touch_dev, 3, 3));

            let screen = misc::virtual_screen();
            let sx = 65 - screen.left;
            let sy = 75 - screen.top;
            let pti_down = build_touch_pti(1, sx, sy, 0x10006, 520);
            assert_eq!(NtUserInjectPointerInput(touch_dev, pti_down.as_ptr(), 1), TRUE);
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERENTER, WM_POINTERENTER, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pid = (msg.wparam & 0xFFFF) as u32;
            let mut ti = [0u8; 144];
            assert_eq!(input::GetPointerTouchInfo(pid, ti.as_mut_ptr()), TRUE);
            assert_eq!(u64::from_le_bytes(ti[16..24].try_into().unwrap()) as usize, touch_dev as usize);
            let pti_up = build_touch_pti(1, sx, sy, 0x40000, 0);
            assert_eq!(NtUserInjectPointerInput(touch_dev, pti_up.as_ptr(), 1), TRUE);
            let _ = message::PeekMessageW(&mut msg, hwnd, WM_POINTERUP, WM_POINTERUP, message::PM_REMOVE);
            let _ = message::PeekMessageW(&mut msg, hwnd, WM_POINTERLEAVE, WM_POINTERLEAVE, message::PM_REMOVE);
            assert_eq!(NtUserRemoveInjectionDevice(touch_dev), TRUE);

            // Unsupported flags cannot publish a device.
            assert_eq!(NtUserInitializePointerDeviceInjectionEx(PT_PEN, 1, null_mut(), POINTER_FEEDBACK_DEFAULT, 1, &mut dev), FALSE);
            assert_eq!(teb::last_error(), e::NOT_SUPPORTED);
            // Live NtUserInitializePointerDeviceInjectionEx (pen, unaligned output).
            let mut raw_pen_dev = [0x77u8; size_of::<HANDLE>() + 2];
            set_error(0x3579);
            assert_eq!(
                NtUserInitializePointerDeviceInjectionEx(
                    PT_PEN,
                    1,
                    null_mut(),
                    POINTER_FEEDBACK_DEFAULT,
                    0,
                    raw_pen_dev.as_mut_ptr().add(1).cast::<HANDLE>(),
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3579);
            assert_eq!((raw_pen_dev[0], raw_pen_dev[size_of::<HANDLE>() + 1]), (0x77, 0x77));
            let pen_dev = raw_pen_dev.as_ptr().add(1).cast::<HANDLE>().read_unaligned();
            assert!(!pen_dev.is_null());
            assert!(pointer_devices_contains(pen_dev, 2, 1));

            let pen_down = build_pen_pti(sx, sy, 0x10006, 888);
            assert_eq!(NtUserInjectPointerInput(pen_dev, pen_down.as_ptr(), 1), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERENTER, WM_POINTERENTER, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_POINTERDOWN, WM_POINTERDOWN, message::PM_REMOVE),
                TRUE
            );
            let pen_pid = (msg.wparam & 0xFFFF) as u32;
            let mut pi = [0u8; 120];
            assert_eq!(input::GetPointerPenInfo(pen_pid, pi.as_mut_ptr()), TRUE);
            assert_eq!(u64::from_le_bytes(pi[16..24].try_into().unwrap()) as usize, pen_dev as usize);
            assert_eq!(u32::from_le_bytes(pi[104..108].try_into().unwrap()), 888);
            let pen_up = build_pen_pti(sx, sy, 0x40000, 0);
            assert_eq!(NtUserInjectPointerInput(pen_dev, pen_up.as_ptr(), 1), TRUE);
            let _ = message::PeekMessageW(&mut msg, hwnd, WM_POINTERUP, WM_POINTERUP, message::PM_REMOVE);
            let _ = message::PeekMessageW(&mut msg, hwnd, WM_POINTERLEAVE, WM_POINTERLEAVE, message::PM_REMOVE);
            assert_eq!(NtUserRemoveInjectionDevice(pen_dev), TRUE);
            assert_eq!(pointer_device_count(), baseline);

            assert_eq!(memory::VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);
            let _ = window::DestroyWindow(hwnd);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }
}
