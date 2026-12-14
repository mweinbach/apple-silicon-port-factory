//! Verified guest-local Win64 `win32u.dll` Raw Input Manager lock-free device
//! property query syscall (`win32u::rim71`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtRIMGetDevicePropertiesLockfree(h_rim_dev: HANDLE,
//!   p_device_properties: *mut u8) -> NTSTATUS`: queries live raw input device
//!   properties (device interface path, injection flag, or mouse/keyboard/HID
//!   attribute block) directly from guest `user32::input` and `misc::hid`
//!   device state without acquiring a `RawInputManagerObject` handle, mutating
//!   host devices, or modifying `TEB.LastErrorValue`.
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `win32kbase.sys`
//! (`reference-pexk4xyk`, ImageBase `0x1c0000000`), `win32kfull.sys`
//! (`reference-qnt2bcs5`, ImageBase `0x1c0000000`), `win32u.dll`
//! (`reference-0yn_yhlg`), and `db/wine12_exports.tsv`:
//! - `win32kbase.sys!NtRIMGetDevicePropertiesLockfree` (`0x1c01e89f0..0x1c01e8a03`)
//!   -> `RIMGetDevicePropertiesLockfree(hRimDev, pProps, isUserMode = 1)`
//!   (`0x1c00e7b70..0x1c00e7ffb`, 8 SEH scopes via `__C_specific_handler`):
//!   - 2 user-mode arguments `(HANDLE, PVOID) -> NTSTATUS`; no DWM,
//!     `IsInputThread`, or capability gate.
//!   - Resolves `hRimDev` first via `RawInputManagerDeviceObjectResolveHandle`
//!     (`0x1c00e9cf0`), returning `STATUS_INVALID_HANDLE` (`0xC0000008`) for
//!     `NULL`, `-1`, `-2`, unknown, or removed device handles before reading
//!     `pProps`.
//!   - Copies `0x28` (40) bytes from `pProps` inside SEH; every user-memory
//!     access fault across all 8 SEH scopes returns `STATUS_INVALID_PARAMETER`
//!     (`0xC000000D`).
//!   - Dispatches on `selector = *(u32 *)(pProps + 0x00)`:
//!     - `4` (device interface path, `0x1c00e7c3e..0x1c00e7d0c`, helper
//!       `0x1c01e826c`): reads `supplied_chars = *(u32 *)(pProps + 0x08)` and
//!       `out_buf = *(u64 *)(pProps + 0x10)`. If `out_buf == NULL`, writes the
//!       required UTF-16 `WCHAR` count including NUL (`needed_chars`) to
//!       `pProps + 0x08`. If `out_buf != NULL`, requires
//!       `supplied_chars >= needed_chars` and `needed_chars > 2` (else
//!       `STATUS_INVALID_PARAMETER`), leaves `pProps` untouched, and copies
//!       the NUL-terminated `\\?\...` UTF-16 path into `out_buf`.
//!     - `5` (pointer-device monitor handle, `0x1c00e7d11..0x1c00e7d6d`):
//!       requires `RIMDEV+0xc8 & 0x80 != 0` (digitizer/pointer device), else
//!       returns `STATUS_INVALID_PARAMETER`.
//!     - `6` (injected-device boolean byte, `0x1c00e7d72..0x1c00e7dc0`): writes
//!       1 byte at `pProps + 0x08` (`0xFF` if `RIMDEV+0xb8 & 0x2000` is set,
//!       else `0x00`), leaving all other bytes untouched.
//!     - Any other selector (`0x1c00e7dc5..0x1c00e7fd6`): dispatches on
//!       `RIMDEV+0x30` (cross-checked with `win32kfull.sys!NtUserGetRawInputDeviceInfo`
//!       at `0x1c01e8d40..0x1c01e8f86` and `win32kbase.sys` `0x1c01aa9b8`):
//!       - Keyboard (`RIM_TYPEKEYBOARD == 1`): writes `*(u32 *)(pProps + 0x00) = 1`
//!         and 28-byte (`0x1c`) `KEYBOARD_ATTRIBUTES` at `pProps + 0x08..0x24`.
//!       - Mouse (`RIM_TYPEMOUSE == 0`): writes `*(u32 *)(pProps + 0x00) = 2`
//!         and 12-byte (`0x0c`) `MOUSE_ATTRIBUTES` at `pProps + 0x08..0x14`
//!         (`MouseIdentifier` bit 15 = `fHasHorizontalWheel`, low 15 bits =
//!         `dwId`).
//!       - HID (`RIM_TYPEHID == 2`): writes `*(u32 *)(pProps + 0x00) = 3`,
//!         `VendorID`/`ProductID`/`VersionNumber` (`u16` at `+0x08/+0x0a/+0x0c`),
//!         and monitor-mapping metadata (`u64` at `+0x10`, `u32` at `+0x18`,
//!         zero when monitor mapping is inactive).
//!
//! # Documented limits
//! - Purely read-only against already-known guest raw input device handles
//!   (`FAKE_MOUSE_DEVICE`, `FAKE_KEYBOARD_DEVICE`, and connected `misc::hid`
//!   devices). Never starts host HID backends or mutates host state.
//! - Keyboard/mouse driver-internal fields not tracked by `user32::input`
//!   (`InputDataQueueLength`, `KeyRepeatMinimum`, `KeyRepeatMaximum`) report 0.
//! - Selector `5` returns `STATUS_INVALID_PARAMETER` because live guest raw
//!   input devices do not carry kernel `tagHID_POINTER_DEVICE_INFO` monitor
//!   bindings; selector `6` reports `0` because live devices are non-injected.
//!
//! # Audited remaining `NtRIM*` syscalls intentionally left untouched
//! - `NtRIMRegisterForInput`: absent from Windows 11 `26100.863`
//!   `win32kbase.sys` and `win32kfull.sys` exports (legacy removed/fail-fast).
//! - `NtRIMRegisterForInputEx` (`win32kfull.sys` `0x1c02520c0`, 10 args):
//!   gates on `win32kbase.sys!RIMIsCurrentProcessTrusted` (`0x1c0011000` ->
//!   `UserUnsafeIsProcessDwm || CheckDwmProcessSecurityIdentifier >= 0`),
//!   failing with `STATUS_ACCESS_DENIED` (`0xC0000022`) for every non-DWM
//!   process.
//! - `NtRIMGetDeviceProperties`, `NtRIMGetDevicePreparsedData`,
//!   `NtRIMGetPhysicalDeviceRect` (also DWM-gated via `0x1c02374f4`),
//!   `NtRIMGetSourceProcessId`, `NtRIMEnableMonitorMappingForDevice`,
//!   `NtRIMUnregisterForInput`, `NtRIMReadInput`, `NtRIMFreeInputBuffer`,
//!   `NtRIMOnPnpNotification`, `NtRIMOnAsyncPnpWorkNotification`,
//!   `NtRIMOnTimerNotification`, `NtRIMDeviceIoControl`: all require a live
//!   `RawInputManagerObject` (`RimHandle`, object tag `1`) resolved via
//!   `RawInputManagerObjectResolveHandle` (`0x1c0074db0`), which is only
//!   created by DWM-gated `NtRIMRegisterForInputEx`.
//! - `NtRIMAddInputObserver`, `NtRIMUpdateInputObserverRegistration`,
//!   `NtRIMObserveNextInput`, `NtRIMRemoveInputObserver`: creation and updates
//!   gate on `0x1c0203154` (system SID via `0x1c0201fa0`, or test-signing mode
//!   `ZwQuerySystemInformation(0x67)` bit 1 via `0x1c01bedcc` plus
//!   `RtlCapabilityCheck("inputObservation"/"inputSuppression")`), failing
//!   with `STATUS_ACCESS_DENIED` in normal guest processes.
//! - `NtRIMSetDeadzoneRotation` (`0x1c01e8e40`): gates on `IsInputThread()`
//!   (`0x1c0013b30`), failing with `5` (`ERROR_ACCESS_DENIED`) outside the RIT.
//! - `NtRIMSetTestModeStatus` (`0x1c01e8fa0`): gates on `0x1c02374f4`
//!   (`EditionIsUsermodeRIMAccessAllowed` -> `IsProcessDwm`), failing with
//!   `STATUS_ACCESS_DENIED` in non-DWM processes.
//! - `NtRIMSetExtendedDeviceProperty` (`0x1c01e8eb0`): requires an injected
//!   Precision Touchpad RIM device (`RIMDEV+0xc8 & 0x80`, `RIMDEV+0xb8 & 0x2000`,
//!   and `pointer_info+0x18 == 7`); failure-only without injected PTP devices.

use crate::kernel32::memory;
use crate::ntdll::{STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::types::{HANDLE, NTSTATUS};
use crate::user32::input::{self, RawInputDeviceKind};
use std::ptr::null_mut;

const RIM_DEVICE_PROPERTIES_SIZE: usize = 0x28;
const RIM_PROP_KEYBOARD: u32 = 1;
const RIM_PROP_MOUSE: u32 = 2;
const RIM_PROP_HID: u32 = 3;
const RIM_PROP_DEVICE_NAME: u32 = 4;
const RIM_PROP_MONITOR_HANDLE: u32 = 5;
const RIM_PROP_IS_INJECTED: u32 = 6;

const RIDI_DEVICENAME: u32 = 0x2000_0007;
const RIDI_DEVICEINFO: u32 = 0x2000_000B;
const RID_DEVICE_INFO_SIZE: usize = 32;

const KEYBOARD_ATTRIBUTES_SIZE: usize = 0x1c;
const MOUSE_ATTRIBUTES_SIZE: usize = 0x0c;

#[inline]
unsafe fn can_read_guest(addr: usize, len: usize) -> bool {
    addr > u16::MAX as usize && memory::guest_io_accessible(addr, len, false)
}

#[inline]
unsafe fn can_write_guest(addr: usize, len: usize) -> bool {
    addr > u16::MAX as usize && memory::guest_io_accessible(addr, len, true)
}

#[inline]
unsafe fn read_guest(addr: usize, dst: &mut [u8]) -> bool {
    can_read_guest(addr, dst.len()) && memory::read_guest_io_bytes(addr as *const u8, dst).is_ok()
}

#[inline]
unsafe fn write_guest(addr: usize, src: &[u8]) -> bool {
    can_write_guest(addr, src.len()) && memory::write_guest_io_bytes(addr as *mut u8, src).is_ok()
}

/// Returns the NUL-terminated UTF-16LE Win32 (`\\?\...`) interface path for a
/// validated live raw input device without modifying `LastError`.
unsafe fn query_device_path_units(dev: &RawInputDeviceKind) -> Option<Vec<u16>> {
    let mut units = match dev {
        RawInputDeviceKind::Mouse | RawInputDeviceKind::Keyboard => {
            let h_dev = match dev {
                RawInputDeviceKind::Mouse => input::FAKE_MOUSE_DEVICE,
                RawInputDeviceKind::Keyboard => input::FAKE_KEYBOARD_DEVICE,
                RawInputDeviceKind::Hid(_) => unreachable!(),
            };
            let mut need = 0u32;
            if input::GetRawInputDeviceInfoW(h_dev, RIDI_DEVICENAME, null_mut(), &mut need) != 0
                || need <= 2
            {
                return None;
            }
            let mut buf = vec![0u16; need as usize];
            let got = input::GetRawInputDeviceInfoW(
                h_dev,
                RIDI_DEVICENAME,
                buf.as_mut_ptr().cast(),
                &mut need,
            );
            if got != need || buf.last().copied() != Some(0) {
                return None;
            }
            buf
        }
        RawInputDeviceKind::Hid(d) => d.path.encode_utf16().chain(std::iter::once(0u16)).collect(),
    };
    if units.len() <= 2 {
        return None;
    }
    // Mirror win32kbase.sys `0x1c01e82d0`: normalize NT `\??\` prefix to Win32 `\\?\`.
    if units.len() >= 4
        && units[0] == b'\\' as u16
        && units[1] == b'?' as u16
        && units[2] == b'?' as u16
        && units[3] == b'\\' as u16
    {
        units[1] = b'\\' as u16;
    }
    Some(units)
}

/// Reads the live 32-byte `RID_DEVICE_INFO` for a validated mouse or keyboard
/// handle without modifying `LastError`.
unsafe fn query_rid_device_info(h_dev: usize) -> Option<[u8; RID_DEVICE_INFO_SIZE]> {
    let mut info = [0u8; RID_DEVICE_INFO_SIZE];
    let mut sz = RID_DEVICE_INFO_SIZE as u32;
    info[..4].copy_from_slice(&sz.to_le_bytes());
    let got = input::GetRawInputDeviceInfoW(h_dev, RIDI_DEVICEINFO, info.as_mut_ptr(), &mut sz);
    (got == RID_DEVICE_INFO_SIZE as u32).then_some(info)
}

#[inline]
fn rd_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn rd_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

/// Queries live raw input device properties without acquiring a
/// `RawInputManagerObject` handle (`win32kbase.sys!NtRIMGetDevicePropertiesLockfree`,
/// `0x1c01e89f0` -> `RIMGetDevicePropertiesLockfree`, `0x1c00e7b70`).
pub unsafe extern "win64" fn NtRIMGetDevicePropertiesLockfree(
    h_rim_dev: HANDLE,
    p_device_properties: *mut u8,
) -> NTSTATUS {
    let Some(dev) = input::resolve_raw_input_device(h_rim_dev as usize) else {
        return STATUS_INVALID_HANDLE;
    };

    let props_addr = p_device_properties as usize;
    let mut in_buf = [0u8; RIM_DEVICE_PROPERTIES_SIZE];
    if !read_guest(props_addr, &mut in_buf) {
        return STATUS_INVALID_PARAMETER;
    }

    let selector = rd_u32_le(&in_buf, 0);
    match selector {
        RIM_PROP_DEVICE_NAME => {
            let Some(units) = query_device_path_units(&dev) else {
                return STATUS_INVALID_PARAMETER;
            };
            let needed_chars = units.len() as u32;
            let supplied_chars = rd_u32_le(&in_buf, 8);
            let out_buf = rd_u64_le(&in_buf, 16) as usize;
            if out_buf == 0 {
                if !write_guest(props_addr + 8, &needed_chars.to_le_bytes()) {
                    return STATUS_INVALID_PARAMETER;
                }
                return STATUS_SUCCESS;
            }
            if supplied_chars < needed_chars || needed_chars <= 2 {
                return STATUS_INVALID_PARAMETER;
            }
            let mut raw = Vec::with_capacity(units.len() * 2);
            for unit in units {
                raw.extend_from_slice(&unit.to_le_bytes());
            }
            if !write_guest(out_buf, &raw) {
                return STATUS_INVALID_PARAMETER;
            }
            STATUS_SUCCESS
        }
        RIM_PROP_MONITOR_HANDLE => {
            // Live mouse, keyboard, and generic HID devices do not carry
            // kernel digitizer `tagHID_POINTER_DEVICE_INFO` monitor bindings.
            STATUS_INVALID_PARAMETER
        }
        RIM_PROP_IS_INJECTED => {
            // Resolved guest mouse/keyboard/HID devices are non-injected
            // (`RIMDEV+0xb8 & 0x2000 == 0`).
            if !write_guest(props_addr + 8, &[0u8]) {
                return STATUS_INVALID_PARAMETER;
            }
            STATUS_SUCCESS
        }
        _ => match dev {
            RawInputDeviceKind::Keyboard => {
                let Some(info) = query_rid_device_info(input::FAKE_KEYBOARD_DEVICE) else {
                    return STATUS_INVALID_PARAMETER;
                };
                let mut attrs = [0u8; KEYBOARD_ATTRIBUTES_SIZE];
                attrs[0] = rd_u32_le(&info, 8) as u8;
                attrs[1] = rd_u32_le(&info, 12) as u8;
                attrs[2..4].copy_from_slice(&(rd_u32_le(&info, 16) as u16).to_le_bytes());
                attrs[4..6].copy_from_slice(&(rd_u32_le(&info, 20) as u16).to_le_bytes());
                attrs[6..8].copy_from_slice(&(rd_u32_le(&info, 24) as u16).to_le_bytes());
                attrs[8..10].copy_from_slice(&(rd_u32_le(&info, 28) as u16).to_le_bytes());
                if !can_write_guest(props_addr, 4)
                    || !can_write_guest(props_addr + 8, KEYBOARD_ATTRIBUTES_SIZE)
                {
                    return STATUS_INVALID_PARAMETER;
                }
                if !write_guest(props_addr, &RIM_PROP_KEYBOARD.to_le_bytes())
                    || !write_guest(props_addr + 8, &attrs)
                {
                    return STATUS_INVALID_PARAMETER;
                }
                STATUS_SUCCESS
            }
            RawInputDeviceKind::Mouse => {
                let Some(info) = query_rid_device_info(input::FAKE_MOUSE_DEVICE) else {
                    return STATUS_INVALID_PARAMETER;
                };
                let dw_id = rd_u32_le(&info, 8);
                let dw_buttons = rd_u32_le(&info, 12);
                let dw_sample_rate = rd_u32_le(&info, 16);
                let has_hwheel = rd_u32_le(&info, 20) != 0;
                let mouse_id = ((dw_id as u16) & 0x7FFF) | if has_hwheel { 0x8000 } else { 0 };
                let mut attrs = [0u8; MOUSE_ATTRIBUTES_SIZE];
                attrs[0..2].copy_from_slice(&mouse_id.to_le_bytes());
                attrs[2..4].copy_from_slice(&(dw_buttons as u16).to_le_bytes());
                attrs[4..6].copy_from_slice(&(dw_sample_rate as u16).to_le_bytes());
                if !can_write_guest(props_addr, 4)
                    || !can_write_guest(props_addr + 8, MOUSE_ATTRIBUTES_SIZE)
                {
                    return STATUS_INVALID_PARAMETER;
                }
                if !write_guest(props_addr, &RIM_PROP_MOUSE.to_le_bytes())
                    || !write_guest(props_addr + 8, &attrs)
                {
                    return STATUS_INVALID_PARAMETER;
                }
                STATUS_SUCCESS
            }
            RawInputDeviceKind::Hid(d) => {
                let mut ids = [0u8; 6];
                ids[0..2].copy_from_slice(&d.desc.vendor_id.to_le_bytes());
                ids[2..4].copy_from_slice(&d.desc.product_id.to_le_bytes());
                ids[4..6].copy_from_slice(&d.desc.version.to_le_bytes());
                let mapping_zeros = [0u8; 12];
                if !can_write_guest(props_addr, 4)
                    || !can_write_guest(props_addr + 8, ids.len())
                    || !can_write_guest(props_addr + 16, mapping_zeros.len())
                {
                    return STATUS_INVALID_PARAMETER;
                }
                if !write_guest(props_addr, &RIM_PROP_HID.to_le_bytes())
                    || !write_guest(props_addr + 8, &ids)
                    || !write_guest(props_addr + 16, &mapping_zeros)
                {
                    return STATUS_INVALID_PARAMETER;
                }
                STATUS_SUCCESS
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::hid;
    use crate::teb;
    use crate::types::TRUE;
    use crate::user32::input::{
        raw_hid_handle, GetRawInputDeviceInfoW, FAKE_KEYBOARD_DEVICE, FAKE_MOUSE_DEVICE,
    };

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    unsafe fn query_device_name(h_dev: usize) -> Vec<u16> {
        let mut need = 0u32;
        assert_eq!(
            GetRawInputDeviceInfoW(h_dev, RIDI_DEVICENAME, null_mut(), &mut need),
            0
        );
        assert!(need > 2);
        let mut buf = vec![0u16; need as usize];
        assert_eq!(
            GetRawInputDeviceInfoW(h_dev, RIDI_DEVICENAME, buf.as_mut_ptr().cast(), &mut need),
            need
        );
        buf
    }

    #[test]
    fn device_properties_lockfree_mouse_keyboard_and_hid_attributes() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _backend = hid::tests::preserve_backend();
        const DEV_ID: u64 = 0xD5_7101;
        let _be = hid::tests::install_fake_dualsense(DEV_ID);
        let hid_dev = hid::devices()
            .into_iter()
            .find(|d| d.desc.id == DEV_ID)
            .expect("fake DualSense registered");
        let h_hid = raw_hid_handle(hid_dev.inst) as HANDLE;
        let h_mouse = FAKE_MOUSE_DEVICE as HANDLE;
        let h_kbd = FAKE_KEYBOARD_DEVICE as HANDLE;

        unsafe {
            teb::set_last_error(0x1357_2468);

            // 1. Mouse attributes (selectors 0 and arbitrary non-4/5/6 selector 99).
            for selector in [0u32, 99u32] {
                let mut props = [0xA5u8; RIM_DEVICE_PROPERTIES_SIZE];
                props[0..4].copy_from_slice(&selector.to_le_bytes());
                assert_eq!(
                    NtRIMGetDevicePropertiesLockfree(h_mouse, props.as_mut_ptr()),
                    STATUS_SUCCESS
                );
                assert_eq!(rd_u32_le(&props, 0), RIM_PROP_MOUSE);
                assert_eq!(&props[4..8], &[0xA5u8; 4]);
                let mouse_id = u16::from_le_bytes([props[8], props[9]]);
                assert_eq!(mouse_id & 0x7FFF, 1);
                assert_eq!(mouse_id >> 15, 1);
                assert_eq!(u16::from_le_bytes([props[10], props[11]]), 5);
                assert_eq!(u16::from_le_bytes([props[12], props[13]]), 1000);
                assert_eq!(u16::from_le_bytes([props[14], props[15]]), 0);
                assert_eq!(rd_u32_le(&props, 16), 0);
                assert_eq!(&props[20..40], &[0xA5u8; 20]);
            }

            // 2. Keyboard attributes.
            let mut kbd = [0x5Au8; RIM_DEVICE_PROPERTIES_SIZE];
            kbd[0..4].copy_from_slice(&0u32.to_le_bytes());
            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_kbd, kbd.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(rd_u32_le(&kbd, 0), RIM_PROP_KEYBOARD);
            assert_eq!(&kbd[4..8], &[0x5Au8; 4]);
            assert_eq!(kbd[8], 4);
            assert_eq!(kbd[9], 0);
            assert_eq!(u16::from_le_bytes([kbd[10], kbd[11]]), 1);
            assert_eq!(u16::from_le_bytes([kbd[12], kbd[13]]), 12);
            assert_eq!(u16::from_le_bytes([kbd[14], kbd[15]]), 3);
            assert_eq!(u16::from_le_bytes([kbd[16], kbd[17]]), 104);
            assert_eq!(&kbd[18..36], &[0u8; 18]);
            assert_eq!(&kbd[36..40], &[0x5Au8; 4]);

            // 3. HID attributes (live fake DualSense).
            let mut hid_props = [0x3Cu8; RIM_DEVICE_PROPERTIES_SIZE];
            hid_props[0..4].copy_from_slice(&0u32.to_le_bytes());
            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_hid, hid_props.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(rd_u32_le(&hid_props, 0), RIM_PROP_HID);
            assert_eq!(&hid_props[4..8], &[0x3Cu8; 4]);
            assert_eq!(
                u16::from_le_bytes([hid_props[8], hid_props[9]]),
                hid_dev.desc.vendor_id
            );
            assert_eq!(
                u16::from_le_bytes([hid_props[10], hid_props[11]]),
                hid_dev.desc.product_id
            );
            assert_eq!(
                u16::from_le_bytes([hid_props[12], hid_props[13]]),
                hid_dev.desc.version
            );
            assert_eq!(&hid_props[14..16], &[0x3Cu8; 2]);
            assert_eq!(rd_u64_le(&hid_props, 16), 0);
            assert_eq!(rd_u32_le(&hid_props, 24), 0);
            assert_eq!(&hid_props[28..40], &[0x3Cu8; 12]);

            // 4. Unaligned buffer (offset +1) for mouse, keyboard, and HID.
            for (h_dev, expected_tag) in [
                (h_mouse, RIM_PROP_MOUSE),
                (h_kbd, RIM_PROP_KEYBOARD),
                (h_hid, RIM_PROP_HID),
            ] {
                let mut raw = [0xCCu8; RIM_DEVICE_PROPERTIES_SIZE + 2];
                raw[1..5].copy_from_slice(&0u32.to_le_bytes());
                assert_eq!(
                    NtRIMGetDevicePropertiesLockfree(h_dev, raw.as_mut_ptr().add(1)),
                    STATUS_SUCCESS
                );
                assert_eq!(raw[0], 0xCC);
                assert_eq!(raw[RIM_DEVICE_PROPERTIES_SIZE + 1], 0xCC);
                assert_eq!(rd_u32_le(&raw, 1), expected_tag);
            }

            // 5. Selector 6 (is_injected): single byte 0 at +0x08; all other 39 bytes untouched.
            for h_dev in [h_mouse, h_kbd, h_hid] {
                let mut inj = [0x77u8; RIM_DEVICE_PROPERTIES_SIZE];
                inj[0..4].copy_from_slice(&RIM_PROP_IS_INJECTED.to_le_bytes());
                assert_eq!(
                    NtRIMGetDevicePropertiesLockfree(h_dev, inj.as_mut_ptr()),
                    STATUS_SUCCESS
                );
                assert_eq!(rd_u32_le(&inj, 0), RIM_PROP_IS_INJECTED);
                assert_eq!(&inj[4..8], &[0x77u8; 4]);
                assert_eq!(inj[8], 0);
                assert_eq!(&inj[9..40], &[0x77u8; 31]);
            }

            // 6. Selector 5 (monitor handle): non-pointer devices return STATUS_INVALID_PARAMETER.
            for h_dev in [h_mouse, h_kbd, h_hid] {
                let mut mon = [0x66u8; RIM_DEVICE_PROPERTIES_SIZE];
                mon[0..4].copy_from_slice(&RIM_PROP_MONITOR_HANDLE.to_le_bytes());
                let before = mon;
                assert_eq!(
                    NtRIMGetDevicePropertiesLockfree(h_dev, mon.as_mut_ptr()),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(mon, before);
            }

            // 7. Removing the HID device immediately invalidates its handle without mutating buffer.
            hid::device_removed(DEV_ID);
            let mut after_rm = [0x88u8; RIM_DEVICE_PROPERTIES_SIZE];
            after_rm[0..4].copy_from_slice(&0u32.to_le_bytes());
            let before_rm = after_rm;
            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_hid, after_rm.as_mut_ptr()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(after_rm, before_rm);

            assert_eq!(teb::last_error(), 0x1357_2468);
        }
    }

    #[test]
    fn device_properties_lockfree_name_query_and_validation() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _backend = hid::tests::preserve_backend();
        const DEV_ID: u64 = 0xD5_7102;
        let _be = hid::tests::install_fake_dualsense(DEV_ID);
        let hid_dev = hid::devices()
            .into_iter()
            .find(|d| d.desc.id == DEV_ID)
            .expect("fake DualSense registered");
        let h_hid = raw_hid_handle(hid_dev.inst);

        unsafe {
            teb::set_last_error(0x2468_1357);

            // 1. Selector 4 size query, short-buffer rejection, and unaligned copy parity.
            for h_raw in [FAKE_MOUSE_DEVICE, FAKE_KEYBOARD_DEVICE, h_hid] {
                let expected = query_device_name(h_raw);
                let h_dev = h_raw as HANDLE;

                let mut props = [0x99u8; RIM_DEVICE_PROPERTIES_SIZE];
                props[0..4].copy_from_slice(&RIM_PROP_DEVICE_NAME.to_le_bytes());
                props[8..12].copy_from_slice(&0u32.to_le_bytes());
                props[16..24].copy_from_slice(&0u64.to_le_bytes());
                assert_eq!(
                    NtRIMGetDevicePropertiesLockfree(h_dev, props.as_mut_ptr()),
                    STATUS_SUCCESS
                );
                assert_eq!(rd_u32_le(&props, 8), expected.len() as u32);
                assert_eq!(&props[4..8], &[0x99u8; 4]);
                assert_eq!(&props[12..16], &[0x99u8; 4]);
                assert_eq!(&props[24..40], &[0x99u8; 16]);

                // Short buffer fails with STATUS_INVALID_PARAMETER and preserves count + buffer.
                let mut short_dst = vec![0xEEu8; expected.len() * 2];
                let short_count = (expected.len() - 1) as u32;
                props[8..12].copy_from_slice(&short_count.to_le_bytes());
                props[16..24].copy_from_slice(&(short_dst.as_mut_ptr() as u64).to_le_bytes());
                assert_eq!(
                    NtRIMGetDevicePropertiesLockfree(h_dev, props.as_mut_ptr()),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(rd_u32_le(&props, 8), short_count);
                assert!(short_dst.iter().all(|&b| b == 0xEE));

                // Exact copy into unaligned destination buffer leaves props + guard bytes intact.
                let mut dst_raw = vec![0xBBu8; expected.len() * 2 + 2];
                let dst_ptr = dst_raw.as_mut_ptr().add(1);
                let cap_chars = (expected.len() + 4) as u32;
                props[8..12].copy_from_slice(&cap_chars.to_le_bytes());
                props[16..24].copy_from_slice(&(dst_ptr as u64).to_le_bytes());
                assert_eq!(
                    NtRIMGetDevicePropertiesLockfree(h_dev, props.as_mut_ptr()),
                    STATUS_SUCCESS
                );
                assert_eq!(rd_u32_le(&props, 8), cap_chars);
                assert_eq!(dst_raw[0], 0xBB);
                assert_eq!(dst_raw[expected.len() * 2 + 1], 0xBB);
                let mut got_units = Vec::with_capacity(expected.len());
                for i in 0..expected.len() {
                    let lo = dst_raw[1 + i * 2];
                    let hi = dst_raw[2 + i * 2];
                    got_units.push(u16::from_le_bytes([lo, hi]));
                }
                assert_eq!(got_units, expected);
            }

            // 2. Invalid handles fail before inspecting pProps.
            let mut valid_buf = [0x44u8; RIM_DEVICE_PROPERTIES_SIZE];
            let valid_before = valid_buf;
            for bad_h in [
                null_mut(),
                usize::MAX as HANDLE,
                (usize::MAX - 1) as HANDLE,
                0xDEADusize as HANDLE,
            ] {
                assert_eq!(
                    NtRIMGetDevicePropertiesLockfree(bad_h, null_mut()),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(
                    NtRIMGetDevicePropertiesLockfree(bad_h, valid_buf.as_mut_ptr()),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(valid_buf, valid_before);
            }

            // 3. Valid handle with null / unmapped pProps returns STATUS_INVALID_PARAMETER.
            let h_mouse = FAKE_MOUSE_DEVICE as HANDLE;
            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_mouse, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_mouse, 0x1000usize as *mut u8),
                STATUS_INVALID_PARAMETER
            );

            // 4. Read-only guest page checks: writes fail cleanly while selector 4
            //    copy from read-only pProps into writable out_buf succeeds.
            let ro_page =
                memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let expected_mouse = query_device_name(FAKE_MOUSE_DEVICE);
            let mut name_dst = vec![0u16; expected_mouse.len()];

            let p0 = ro_page.cast::<u8>();
            let p4_size = p0.add(0x40);
            let p4_copy = p0.add(0x80);
            let p4_bad = p0.add(0xC0);
            let p6 = p0.add(0x100);

            std::ptr::write_bytes(p0, 0, 0x140);
            p4_size.cast::<u32>().write_unaligned(RIM_PROP_DEVICE_NAME);

            p4_copy.cast::<u32>().write_unaligned(RIM_PROP_DEVICE_NAME);
            p4_copy
                .add(8)
                .cast::<u32>()
                .write_unaligned(expected_mouse.len() as u32);
            p4_copy
                .add(16)
                .cast::<u64>()
                .write_unaligned(name_dst.as_mut_ptr() as u64);

            p4_bad.cast::<u32>().write_unaligned(RIM_PROP_DEVICE_NAME);
            p4_bad
                .add(8)
                .cast::<u32>()
                .write_unaligned(expected_mouse.len() as u32);
            p4_bad
                .add(16)
                .cast::<u64>()
                .write_unaligned(p0.add(0x400) as u64);

            p6.cast::<u32>().write_unaligned(RIM_PROP_IS_INJECTED);

            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_mouse, p0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_mouse, p4_size),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_mouse, p4_copy),
                STATUS_SUCCESS
            );
            assert_eq!(name_dst, expected_mouse);
            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_mouse, p4_bad),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtRIMGetDevicePropertiesLockfree(h_mouse, p6),
                STATUS_INVALID_PARAMETER
            );

            assert_eq!(memory::VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);
            hid::device_removed(DEV_ID);
            assert_eq!(teb::last_error(), 0x2468_1357);
        }
    }
}
