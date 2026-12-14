//! Verified metadata-backed `win32u.dll` Raw Input Manager query syscalls
//! (`win32u::rimquery`), converting 3 `NtRIM*` Wine 12 `-syscall` entries into
//! native providers backed directly by existing `user32::input` and `misc::hid`
//! raw input device metadata:
//! - `NtRIMAreSiblingDevices`
//! - `NtRIMQueryDevicePath`
//! - `NtRIMGetDevicePreparsedDataLockfree`
//!
//! # Primary sources
//! - System Informer (`winsiderss/systeminformer` `phnt/include/ntuser.h`,
//!   MIT/CC0) for verified Win10/Win11 x64 syscall signatures, widths,
//!   return types, and behavioral remarks:
//!   - `NtRIMAreSiblingDevices`: 3 args (`HANDLE`, `HANDLE`, `PULONG`);
//!     compares two RIM devices for shared physical ancestry; writes a 4-byte
//!     logical `ULONG` (`0`/`1`), leaving the output untouched on handle/error
//!     failures.
//!   - `NtRIMQueryDevicePath`: 2 args (`PUNICODE_STRING`, `PHANDLE`); resolves
//!     a raw input device interface path to its live device handle.
//!   - `NtRIMGetDevicePreparsedDataLockfree`: 3 args (`HANDLE`, `PVOID`,
//!     `PULONG`); lock-free HID preparsed-data query (`Buffer == NULL` writes
//!     the required size to `*BufferSize`; non-NULL copies `min(*BufferSize,
//!     preparsed_size)` without updating `*BufferSize` or failing on a short
//!     buffer; non-HID devices return `STATUS_INVALID_PARAMETER`).
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for x64
//!   arity cross-check (`NtRIMGetDevicePreparsedDataLockfree` = 3).
//! - Wine 12 (`dlls/win32u/win32u.spec`, `dlls/win32u/win32syscalls.h`,
//!   LGPL-2.1-or-later) for syscall export names.
//!
//! # Documented limits
//! - Purely read-only against already-known guest raw input device metadata
//!   (`FAKE_MOUSE_DEVICE`, `FAKE_KEYBOARD_DEVICE`, and connected `misc::hid`
//!   devices). Never starts host HID backends or performs host device control.
//! - Physical ancestry for `NtRIMAreSiblingDevices` treats identical live
//!   devices and distinct connected HID interfaces sharing the same non-zero
//!   `(location, vendor_id, product_id, bluetooth)` port identity as siblings.
//! - `NtRIMQueryDevicePath` matches ASCII case-insensitively across `\\?\`
//!   and `\??\` prefixes, consistent with Win32/NT device interface paths.
//!
//! # Audited `NtRIM*` candidates intentionally left untouched
//! - `NtRIMGetDevicePreparsedData`, `NtRIMGetPhysicalDeviceRect`,
//!   `NtRIMGetSourceProcessId`, `NtRIMEnableMonitorMappingForDevice`,
//!   `NtRIMUnregisterForInput`, `NtRIMReadInput`, `NtRIMFreeInputBuffer`,
//!   `NtRIMOnPnpNotification`, `NtRIMOnAsyncPnpWorkNotification`,
//!   `NtRIMOnTimerNotification`: require a `RawInputManagerObject` (`RimHandle`)
//!   handle whose creator (`NtRIMRegisterForInputEx`) is blocked below, and
//!   `NtRIMEnableMonitorMappingForDevice` / `NtRIMOnTimerNotification` have
//!   private ownership/signature details.
//! - `NtRIMGetDeviceProperties`, `NtRIMGetDevicePropertiesLockfree`:
//!   `struct RIM_DEVICE_PROPERTIES` is forward-declared opaque in `phnt` with
//!   no verified public layout.
//! - `NtRIMRegisterForInput`: legacy client entry raises fail-fast (`phnt`);
//!   no verified syscall contract.
//! - `NtRIMRegisterForInputEx`: `struct _RIM_USAGE_ANDPAGE` layout and
//!   `DwInputType` bitmasks are opaque/undocumented in `phnt` and Wine 12.
//! - `NtRIMDeviceIoControl`: `phnt` marks `Param9` unverified, and host device
//!   I/O control is out of scope.
//! - `NtRIMAddInputObserver`, `NtRIMRemoveInputObserver`,
//!   `NtRIMObserveNextInput`, `NtRIMUpdateInputObserverRegistration`:
//!   conflicting `NtRIMAddInputObserver` arity (`phnt` 8 vs `drsyscall` 7) and
//!   undocumented observer buffer/configuration layouts.
//! - `NtRIMSetDeadzoneRotation`, `NtRIMSetExtendedDeviceProperty`,
//!   `NtRIMSetTestModeStatus`: undocumented rotation/property/flag schemas and
//!   unobserved or privilege-gated kernel state.

use super::UnicodeString;
use crate::misc::hid;
use crate::types::{HANDLE, NTSTATUS};
use crate::user32::{
    guest,
    input::{self, RawInputDeviceKind},
};
use std::mem::{offset_of, size_of};
use std::ptr::addr_of;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_ACCESS_VIOLATION: NTSTATUS = 0xc000_0005u32 as NTSTATUS;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as NTSTATUS;
const STATUS_OBJECT_NAME_NOT_FOUND: NTSTATUS = 0xc000_0034u32 as NTSTATUS;

const _: () = {
    assert!(size_of::<UnicodeString>() == 16);
    assert!(offset_of!(UnicodeString, length) == 0);
    assert!(offset_of!(UnicodeString, maximum_length) == 2);
    assert!(offset_of!(UnicodeString, buffer) == 8);
};

fn devices_share_ancestry(a: &RawInputDeviceKind, b: &RawInputDeviceKind) -> bool {
    match (a, b) {
        (RawInputDeviceKind::Mouse, RawInputDeviceKind::Mouse)
        | (RawInputDeviceKind::Keyboard, RawInputDeviceKind::Keyboard) => true,
        (RawInputDeviceKind::Hid(d1), RawInputDeviceKind::Hid(d2)) => {
            d1.desc.id == d2.desc.id
                || (d1.desc.location != 0
                    && d1.desc.location == d2.desc.location
                    && d1.desc.vendor_id == d2.desc.vendor_id
                    && d1.desc.product_id == d2.desc.product_id
                    && d1.desc.bluetooth == d2.desc.bluetooth)
        }
        _ => false,
    }
}

/// Compares two live raw input device handles for a shared physical ancestry
/// identifier (`phnt/include/ntuser.h`). Writes a 4-byte logical `ULONG`
/// (`0` or `1`) on success and leaves `*siblings` untouched on failure.
pub unsafe extern "win64" fn NtRIMAreSiblingDevices(
    device_handle_1: HANDLE,
    device_handle_2: HANDLE,
    siblings: *mut u32,
) -> NTSTATUS {
    if siblings.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest::valid(siblings as usize, size_of::<u32>(), true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let (Some(dev1), Some(dev2)) = (
        input::resolve_raw_input_device(device_handle_1 as usize),
        input::resolve_raw_input_device(device_handle_2 as usize),
    ) else {
        return STATUS_INVALID_HANDLE;
    };
    siblings.write_unaligned(u32::from(devices_share_ancestry(&dev1, &dev2)));
    STATUS_SUCCESS
}

/// Resolves a raw input device interface path (`UNICODE_STRING`) to its live
/// raw input device handle (`phnt/include/ntuser.h`), leaving `*ph_rim_dev`
/// untouched on failure.
pub unsafe extern "win64" fn NtRIMQueryDevicePath(
    pus_device_path: *const UnicodeString,
    ph_rim_dev: *mut HANDLE,
) -> NTSTATUS {
    if pus_device_path.is_null() || ph_rim_dev.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest::valid(pus_device_path as usize, size_of::<UnicodeString>(), false)
        || !guest::valid(ph_rim_dev as usize, size_of::<HANDLE>(), true)
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let length = addr_of!((*pus_device_path).length).read_unaligned() as usize;
    let max_len = addr_of!((*pus_device_path).maximum_length).read_unaligned() as usize;
    let buffer = addr_of!((*pus_device_path).buffer).read_unaligned();
    if length == 0 || (length & 1) != 0 || length > max_len || buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest::valid(buffer as usize, length, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut units = crate::strings::read_wide_slice(buffer, length / 2);
    if units.last().copied() == Some(0) {
        units.pop();
    }
    if units.is_empty() || units.contains(&0) {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(path) = String::from_utf16(&units) else {
        return STATUS_OBJECT_NAME_NOT_FOUND;
    };
    let Some(h_dev) = input::find_raw_input_device_by_path(&path) else {
        return STATUS_OBJECT_NAME_NOT_FOUND;
    };
    ph_rim_dev.write_unaligned(h_dev as HANDLE);
    STATUS_SUCCESS
}

/// Retrieves HID preparsed data for a live raw input HID device without
/// acquiring a RIM registration handle (`phnt/include/ntuser.h`, DynamoRIO
/// `drsyscall`).
///
/// - `p_buffer == NULL`: writes the required byte length to `*pdw_buffer_size`
///   and returns `STATUS_SUCCESS`.
/// - `p_buffer != NULL`: copies `min(*pdw_buffer_size, preparsed_size)` bytes
///   without modifying `*pdw_buffer_size` or failing on a short buffer.
/// - Non-HID raw input devices (mouse/keyboard) return
///   `STATUS_INVALID_PARAMETER`.
pub unsafe extern "win64" fn NtRIMGetDevicePreparsedDataLockfree(
    h_rim_dev: HANDLE,
    p_buffer: *mut u8,
    pdw_buffer_size: *mut u32,
) -> NTSTATUS {
    if pdw_buffer_size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest::valid(pdw_buffer_size as usize, size_of::<u32>(), true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let dev = match input::resolve_raw_input_device(h_rim_dev as usize) {
        Some(RawInputDeviceKind::Hid(dev)) => dev,
        Some(RawInputDeviceKind::Mouse | RawInputDeviceKind::Keyboard) => {
            return STATUS_INVALID_PARAMETER;
        }
        None => return STATUS_INVALID_HANDLE,
    };
    let blob = hid::raw_preparsed_bytes(&dev);
    if p_buffer.is_null() {
        pdw_buffer_size.write_unaligned(blob.len() as u32);
        return STATUS_SUCCESS;
    }
    let supplied = pdw_buffer_size.read_unaligned() as usize;
    let copy_len = supplied.min(blob.len());
    if copy_len > 0 {
        if !guest::valid(p_buffer as usize, copy_len, true) {
            return STATUS_ACCESS_VIOLATION;
        }
        std::ptr::copy_nonoverlapping(blob.as_ptr(), p_buffer, copy_len);
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::hid::{self, DeviceDesc, HidP_GetCaps, RAW_PREPARSED_SIZE};
    use crate::user32::input::{
        raw_hid_handle, GetRawInputDeviceInfoW, FAKE_KEYBOARD_DEVICE, FAKE_MOUSE_DEVICE,
    };
    use std::ptr::{null, null_mut};

    const RIDI_PREPARSEDDATA: u32 = 0x2000_0005;
    const RIDI_DEVICENAME: u32 = 0x2000_0007;
    const HIDP_STATUS_SUCCESS: NTSTATUS = 0x0011_0000;

    fn make_us(units: &mut Vec<u16>) -> UnicodeString {
        let byte_len = (units.len() * 2) as u16;
        UnicodeString {
            length: byte_len,
            maximum_length: byte_len,
            _pad: 0,
            buffer: units.as_mut_ptr(),
        }
    }

    unsafe fn query_device_name(h_dev: usize) -> String {
        let mut need = 0u32;
        assert_eq!(
            GetRawInputDeviceInfoW(h_dev, RIDI_DEVICENAME, null_mut(), &mut need),
            0
        );
        assert!(need > 1);
        let mut buf = vec![0u16; need as usize];
        assert_eq!(
            GetRawInputDeviceInfoW(h_dev, RIDI_DEVICENAME, buf.as_mut_ptr().cast(), &mut need),
            need
        );
        String::from_utf16(&buf[..buf.len() - 1]).expect("valid UTF-16 device path")
    }

    #[test]
    fn query_device_path_round_trips_and_validates_inputs() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _backend = hid::tests::preserve_backend();
        const DEV_ID: u64 = 0xD5_9101;
        let _be = hid::tests::install_fake_dualsense(DEV_ID);
        let hid_dev = hid::devices()
            .into_iter()
            .find(|d| d.desc.id == DEV_ID)
            .expect("fake DualSense registered");
        let hid_h = raw_hid_handle(hid_dev.inst);

        unsafe {
            // Positive: mouse, keyboard, and HID paths round-trip via GetRawInputDeviceInfoW.
            for (expected_h, label) in [
                (FAKE_MOUSE_DEVICE, "mouse"),
                (FAKE_KEYBOARD_DEVICE, "keyboard"),
                (hid_h, "hid"),
            ] {
                let path = query_device_name(expected_h);
                let mut units: Vec<u16> = path.encode_utf16().collect();
                let us = make_us(&mut units);
                let mut out: HANDLE = 0xBAD0usize as HANDLE;
                assert_eq!(
                    NtRIMQueryDevicePath(&raw const us, &raw mut out),
                    STATUS_SUCCESS,
                    "exact path failed for {label}"
                );
                assert_eq!(out as usize, expected_h, "wrong handle for {label}");

                // Case-insensitive + NT \??\ prefix + optional trailing NUL.
                let nt_lower = path.replacen("\\\\?\\", "\\??\\", 1).to_ascii_lowercase();
                let mut nt_units: Vec<u16> = nt_lower.encode_utf16().chain([0u16]).collect();
                let nt_us = make_us(&mut nt_units);
                let mut out2: HANDLE = null_mut();
                assert_eq!(
                    NtRIMQueryDevicePath(&raw const nt_us, &raw mut out2),
                    STATUS_SUCCESS,
                    "nt lowercase path failed for {label}"
                );
                assert_eq!(out2 as usize, expected_h);
            }

            // Positive: unaligned UNICODE_STRING and unaligned output HANDLE.
            let mouse_path = query_device_name(FAKE_MOUSE_DEVICE);
            let mut mouse_units: Vec<u16> = mouse_path.encode_utf16().collect();
            let mut us_raw = [0u8; size_of::<UnicodeString>() + 2];
            let us_unaligned = us_raw.as_mut_ptr().add(1).cast::<UnicodeString>();
            us_unaligned.write_unaligned(make_us(&mut mouse_units));
            let mut out_raw = [0xAAu8; size_of::<HANDLE>() + 2];
            let out_unaligned = out_raw.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                NtRIMQueryDevicePath(us_unaligned, out_unaligned),
                STATUS_SUCCESS
            );
            assert_eq!(out_unaligned.read_unaligned() as usize, FAKE_MOUSE_DEVICE);
            assert_eq!(out_raw[0], 0xAA);
            assert_eq!(out_raw[size_of::<HANDLE>() + 1], 0xAA);

            // Negative: null/unmapped pointers and malformed UNICODE_STRING leave sentinel intact.
            let sentinel = 0x5555_1234usize as HANDLE;
            let mut out = sentinel;
            let good_us = make_us(&mut mouse_units);
            assert_eq!(
                NtRIMQueryDevicePath(null(), &raw mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, sentinel);
            assert_eq!(
                NtRIMQueryDevicePath(&raw const good_us, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtRIMQueryDevicePath(0x1000usize as *const UnicodeString, &raw mut out),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtRIMQueryDevicePath(&raw const good_us, 0x1000usize as *mut HANDLE),
                STATUS_ACCESS_VIOLATION
            );

            let empty_us = UnicodeString {
                length: 0,
                maximum_length: 0,
                _pad: 0,
                buffer: mouse_units.as_mut_ptr(),
            };
            assert_eq!(
                NtRIMQueryDevicePath(&raw const empty_us, &raw mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, sentinel);

            let odd_us = UnicodeString {
                length: 3,
                maximum_length: 4,
                _pad: 0,
                buffer: mouse_units.as_mut_ptr(),
            };
            assert_eq!(
                NtRIMQueryDevicePath(&raw const odd_us, &raw mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, sentinel);

            let over_us = UnicodeString {
                length: 8,
                maximum_length: 4,
                _pad: 0,
                buffer: mouse_units.as_mut_ptr(),
            };
            assert_eq!(
                NtRIMQueryDevicePath(&raw const over_us, &raw mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, sentinel);

            let null_buf_us = UnicodeString {
                length: 4,
                maximum_length: 4,
                _pad: 0,
                buffer: null_mut(),
            };
            assert_eq!(
                NtRIMQueryDevicePath(&raw const null_buf_us, &raw mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, sentinel);

            let bad_buf_us = UnicodeString {
                length: 4,
                maximum_length: 4,
                _pad: 0,
                buffer: 0x1000usize as *mut u16,
            };
            assert_eq!(
                NtRIMQueryDevicePath(&raw const bad_buf_us, &raw mut out),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(out, sentinel);

            let mut embedded_nul: Vec<u16> = "\\\\?\\HID\0#BAD".encode_utf16().collect();
            let emb_us = make_us(&mut embedded_nul);
            assert_eq!(
                NtRIMQueryDevicePath(&raw const emb_us, &raw mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, sentinel);

            let mut missing: Vec<u16> =
                "\\\\?\\HID#VID_9999&PID_9999#Missing#{4d1e55b2-f16f-11cf-88cb-001111000030}"
                    .encode_utf16()
                    .collect();
            let missing_us = make_us(&mut missing);
            assert_eq!(
                NtRIMQueryDevicePath(&raw const missing_us, &raw mut out),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(out, sentinel);

            // Disconnecting the HID device removes it from path lookup immediately.
            let hid_path = hid_dev.path.clone();
            hid::device_removed(DEV_ID);
            let mut removed_units: Vec<u16> = hid_path.encode_utf16().collect();
            let removed_us = make_us(&mut removed_units);
            assert_eq!(
                NtRIMQueryDevicePath(&raw const removed_us, &raw mut out),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(out, sentinel);
        }
    }

    #[test]
    fn are_sibling_devices_checks_ancestry_and_preserves_output_on_error() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _backend = hid::tests::preserve_backend();
        const DEV_A: u64 = 0xD5_9201;
        const DEV_A_SIBLING: u64 = 0xD5_9202;
        const DEV_B_OTHER_PORT: u64 = 0xD5_9203;
        const DEV_C_NOLOC_1: u64 = 0xD5_9204;
        const DEV_C_NOLOC_2: u64 = 0xD5_9205;

        let _be = hid::tests::install_fake_dualsense(DEV_A);
        let desc_template = DeviceDesc {
            id: DEV_A_SIBLING,
            vendor_id: 0x054c,
            product_id: 0x0ce6,
            version: 0x0100,
            bluetooth: false,
            location: 0x0011_0000, // same USB port as install_fake_dualsense
            manufacturer: Some("Sony Interactive Entertainment".into()),
            product: Some("DualSense Interface 2".into()),
            serial: None,
            report_descriptor: hid::parse::tests::dualsense_usb(),
            gc_supported: true,
        };
        assert!(hid::device_added(desc_template.clone()));
        assert!(hid::device_added(DeviceDesc {
            id: DEV_B_OTHER_PORT,
            location: 0x0022_0000,
            ..desc_template.clone()
        }));
        assert!(hid::device_added(DeviceDesc {
            id: DEV_C_NOLOC_1,
            location: 0,
            ..desc_template.clone()
        }));
        assert!(hid::device_added(DeviceDesc {
            id: DEV_C_NOLOC_2,
            location: 0,
            ..desc_template
        }));

        let find_h = |id: u64| -> HANDLE {
            let d = hid::devices()
                .into_iter()
                .find(|d| d.desc.id == id)
                .expect("test HID device present");
            raw_hid_handle(d.inst) as HANDLE
        };
        let h_a = find_h(DEV_A);
        let h_sib = find_h(DEV_A_SIBLING);
        let h_other = find_h(DEV_B_OTHER_PORT);
        let h_noloc1 = find_h(DEV_C_NOLOC_1);
        let h_noloc2 = find_h(DEV_C_NOLOC_2);
        let h_mouse = FAKE_MOUSE_DEVICE as HANDLE;
        let h_kbd = FAKE_KEYBOARD_DEVICE as HANDLE;

        unsafe {
            // Positive: verify strictly 4-byte write (upper 4 bytes remain untouched).
            let mut slot = [0xDEADBEEFu32, 0xCAFEBABEu32];
            assert_eq!(
                NtRIMAreSiblingDevices(h_mouse, h_mouse, slot.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(slot, [1, 0xCAFEBABE]);

            assert_eq!(
                NtRIMAreSiblingDevices(h_mouse, h_kbd, slot.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(slot, [0, 0xCAFEBABE]);

            assert_eq!(
                NtRIMAreSiblingDevices(h_a, h_sib, slot.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(slot, [1, 0xCAFEBABE]);

            assert_eq!(
                NtRIMAreSiblingDevices(h_a, h_other, slot.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(slot, [0, 0xCAFEBABE]);

            // Unspecified port (location == 0) must not falsely match distinct devices.
            assert_eq!(
                NtRIMAreSiblingDevices(h_noloc1, h_noloc2, slot.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(slot, [0, 0xCAFEBABE]);
            assert_eq!(
                NtRIMAreSiblingDevices(h_noloc1, h_noloc1, slot.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(slot, [1, 0xCAFEBABE]);

            // Positive: unaligned PULONG output.
            let mut raw = [0x77u8; 6];
            let unaligned = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                NtRIMAreSiblingDevices(h_kbd, h_kbd, unaligned),
                STATUS_SUCCESS
            );
            assert_eq!(unaligned.read_unaligned(), 1);
            assert_eq!(raw[0], 0x77);
            assert_eq!(raw[5], 0x77);

            // Negative: null / unmapped output pointer and invalid handles.
            assert_eq!(
                NtRIMAreSiblingDevices(h_mouse, h_kbd, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtRIMAreSiblingDevices(h_mouse, h_kbd, 0x1000usize as *mut u32),
                STATUS_ACCESS_VIOLATION
            );

            let mut untouched = 0x1357_2468u32;
            for (d1, d2) in [
                (null_mut(), h_mouse),
                (h_mouse, null_mut()),
                (0xDEADusize as HANDLE, h_kbd),
                (h_kbd, 0xDEADusize as HANDLE),
            ] {
                assert_eq!(
                    NtRIMAreSiblingDevices(d1, d2, &raw mut untouched),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(untouched, 0x1357_2468);
            }

            // Disconnecting a HID device invalidates its handle without touching output.
            hid::device_removed(DEV_A_SIBLING);
            assert_eq!(
                NtRIMAreSiblingDevices(h_a, h_sib, &raw mut untouched),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(untouched, 0x1357_2468);
        }

        for id in [DEV_A, DEV_B_OTHER_PORT, DEV_C_NOLOC_1, DEV_C_NOLOC_2] {
            hid::device_removed(id);
        }
    }

    #[test]
    fn get_device_preparsed_data_lockfree_reads_hid_and_rejects_non_hid() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let _backend = hid::tests::preserve_backend();
        const DEV_ID: u64 = 0xD5_9301;
        let _be = hid::tests::install_fake_dualsense(DEV_ID);
        let dev = hid::devices()
            .into_iter()
            .find(|d| d.desc.id == DEV_ID)
            .expect("fake DualSense registered");
        let h_hid = raw_hid_handle(dev.inst);
        let h_hid_ptr = h_hid as HANDLE;

        unsafe {
            // 1. Size query (PBuffer == NULL) returns RAW_PREPARSED_SIZE.
            let mut sz = 0u32;
            assert_eq!(
                NtRIMGetDevicePreparsedDataLockfree(h_hid_ptr, null_mut(), &raw mut sz),
                STATUS_SUCCESS
            );
            assert_eq!(sz as usize, RAW_PREPARSED_SIZE);

            // 2. Full copy matches GetRawInputDeviceInfoW(RIDI_PREPARSEDDATA) and HidP_GetCaps.
            let mut expected = vec![0u8; RAW_PREPARSED_SIZE];
            let mut expected_sz = RAW_PREPARSED_SIZE as u32;
            assert_eq!(
                GetRawInputDeviceInfoW(
                    h_hid,
                    RIDI_PREPARSEDDATA,
                    expected.as_mut_ptr(),
                    &mut expected_sz
                ),
                RAW_PREPARSED_SIZE as u32
            );

            let mut buf = vec![0xCCu8; RAW_PREPARSED_SIZE + 4];
            let mut cap = (RAW_PREPARSED_SIZE + 4) as u32;
            assert_eq!(
                NtRIMGetDevicePreparsedDataLockfree(h_hid_ptr, buf.as_mut_ptr(), &raw mut cap),
                STATUS_SUCCESS
            );
            assert_eq!(&buf[..RAW_PREPARSED_SIZE], &expected[..]);
            assert_eq!(&buf[RAW_PREPARSED_SIZE..], &[0xCCu8; 4]);
            assert_eq!(cap, (RAW_PREPARSED_SIZE + 4) as u32);

            let mut caps = [0u8; 64];
            assert_eq!(
                HidP_GetCaps(buf.as_ptr(), caps.as_mut_ptr()),
                HIDP_STATUS_SUCCESS
            );
            assert_eq!(u16::from_le_bytes([caps[0], caps[1]]), dev.caps.usage);
            assert_eq!(u16::from_le_bytes([caps[2], caps[3]]), dev.caps.usage_page);
            assert_eq!(
                u16::from_le_bytes([caps[4], caps[5]]),
                dev.caps.report_len[0]
            );

            // 3. Short non-NULL buffer copies prefix without updating *PdwBufferSize (phnt contract).
            let mut short_buf = [0xEEu8; RAW_PREPARSED_SIZE];
            let mut short_sz = 8u32;
            assert_eq!(
                NtRIMGetDevicePreparsedDataLockfree(
                    h_hid_ptr,
                    short_buf.as_mut_ptr(),
                    &raw mut short_sz
                ),
                STATUS_SUCCESS
            );
            assert_eq!(&short_buf[..8], &expected[..8]);
            assert_eq!(&short_buf[8..], &[0xEEu8; RAW_PREPARSED_SIZE - 8]);
            assert_eq!(short_sz, 8);

            // 4. Zero-length non-NULL copy leaves buffer and size untouched.
            let mut zero_buf = [0x99u8; 4];
            let mut zero_sz = 0u32;
            assert_eq!(
                NtRIMGetDevicePreparsedDataLockfree(
                    h_hid_ptr,
                    zero_buf.as_mut_ptr(),
                    &raw mut zero_sz
                ),
                STATUS_SUCCESS
            );
            assert_eq!(zero_buf, [0x99u8; 4]);
            assert_eq!(zero_sz, 0);

            // 5. Unaligned buffer and unaligned size pointer.
            let mut unaligned_buf = [0x5Au8; RAW_PREPARSED_SIZE + 2];
            let mut unaligned_sz_raw = [0x44u8; 6];
            let unaligned_sz = unaligned_sz_raw.as_mut_ptr().add(1).cast::<u32>();
            unaligned_sz.write_unaligned(RAW_PREPARSED_SIZE as u32);
            assert_eq!(
                NtRIMGetDevicePreparsedDataLockfree(
                    h_hid_ptr,
                    unaligned_buf.as_mut_ptr().add(1),
                    unaligned_sz
                ),
                STATUS_SUCCESS
            );
            assert_eq!(&unaligned_buf[1..1 + RAW_PREPARSED_SIZE], &expected[..]);
            assert_eq!(unaligned_buf[0], 0x5A);
            assert_eq!(unaligned_buf[1 + RAW_PREPARSED_SIZE], 0x5A);
            assert_eq!(unaligned_sz.read_unaligned(), RAW_PREPARSED_SIZE as u32);

            // 6. Negative: null/unmapped size, non-HID devices, invalid/removed handles, bad buffer.
            assert_eq!(
                NtRIMGetDevicePreparsedDataLockfree(h_hid_ptr, null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtRIMGetDevicePreparsedDataLockfree(h_hid_ptr, null_mut(), 0x1000usize as *mut u32),
                STATUS_ACCESS_VIOLATION
            );

            let mut bad_buf_sz = 8u32;
            assert_eq!(
                NtRIMGetDevicePreparsedDataLockfree(
                    h_hid_ptr,
                    0x1000usize as *mut u8,
                    &raw mut bad_buf_sz
                ),
                STATUS_ACCESS_VIOLATION
            );

            let mut sentinel_sz = 0x4242u32;
            for non_hid in [FAKE_MOUSE_DEVICE as HANDLE, FAKE_KEYBOARD_DEVICE as HANDLE] {
                assert_eq!(
                    NtRIMGetDevicePreparsedDataLockfree(non_hid, null_mut(), &raw mut sentinel_sz),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(sentinel_sz, 0x4242);
            }
            for invalid in [null_mut(), 0xDEADusize as HANDLE] {
                assert_eq!(
                    NtRIMGetDevicePreparsedDataLockfree(invalid, null_mut(), &raw mut sentinel_sz),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(sentinel_sz, 0x4242);
            }

            hid::device_removed(DEV_ID);
            assert_eq!(
                NtRIMGetDevicePreparsedDataLockfree(h_hid_ptr, null_mut(), &raw mut sentinel_sz),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(sentinel_sz, 0x4242);
        }
    }
}
