//! Guest-local Win64 `win32u!NtUserGetExtendedPointerDeviceProperty`
//! implementation for genuine live guest-created Precision Touchpad devices
//! (`win32u::prop315`).
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `win32kbase.sys`
//! (`reference-pexk4xyk/win32kbase.sys`, PDB `6D76500C9E5AA59812CC93815DB95EA2`)
//! and `win32kfull.sys` (`reference-qnt2bcs5/win32kfull.sys`, PDB
//! `AD4A432B6CF0B6268BFD5143A39F4EFA`):
//! - `win32kbase!NtUserGetExtendedPointerDeviceProperty` (`0x1d37c0..0x1d38d3`):
//!   - 2 arguments `(HANDLE device, POINTER_DEVICE_EXTENDED_PROPERTY *property) -> BOOL`.
//!   - `POINTER_DEVICE_EXTENDED_PROPERTY` is 20 bytes (`0x14`):
//!     - `+0x00`: `id: u32` (`POINTER_DEVICE_EXTENDED_PROPERTY_ID`)
//!     - `+0x04..+0x14`: `data: [u8; 16]`
//!   - Validation order:
//!     1. `property == NULL` -> `ERROR_INVALID_PARAMETER (87)` (checked before
//!        device handle validation).
//!     2. `HMValidateHandleWithDescriptor(device, 0x13 /* TYPE_DEVICEINFO */, 0)`:
//!        invalid/unknown/removed handle -> `ERROR_INVALID_HANDLE (6)`.
//!     3. `DEVICEINFO+0xc8 & 0x80 == 0` (live non-pointer input device) ->
//!        `ERROR_INVALID_PARAMETER (87)` before touching `property`.
//!     4. Unaligned 20-byte guest read (`movups` + `movl`, no alignment probe)
//!        under SEH (`SetLastNtError` -> `ERROR_NOACCESS (998)` on fault).
//!     5. `RIMGetExtendedPointerDeviceProperty(pPointerDeviceInfo, &local)`:
//!        on failure converts `NTSTATUS` via `RtlNtStatusToDosError`
//!        (`STATUS_INVALID_PARAMETER = 0xC000000D` -> `ERROR_INVALID_PARAMETER (87)`).
//!     6. Unaligned 20-byte guest write (`RtlCopyVolatileMemory`, 20 bytes)
//!        under SEH (`ERROR_NOACCESS (998)` on fault), returning `TRUE` and
//!        preserving caller `LastError`.
//! - `win32kbase!ValidateProperty` (`0x1fc524..0x1fc56e`) &
//!   `RIMGetExtendedPointerDeviceProperty` (`0x1fc578..0x1fc66a`):
//!   - Defined property IDs are `0..=7` (`MAX = 8`), strictly requiring internal
//!     `tagHID_POINTER_DEVICE_INFO+0x18 == 7` (`RIMIDESetPointerDeviceType`
//!     `0x1f8ac0`: Digitizer page `0x0D`, Touch Pad usage `0x05` -> internal
//!     type `7`, translated to public `POINTER_DEVICE_TYPE_TOUCH_PAD = 4` by
//!     `win32kfull!_GetPointerDeviceInfoProperties` `0x1c4c9c`).
//!   - Out-of-range IDs (`id >= 8`, including `>= 0x8000_0000` which retail's
//!     signed `cmpl $8; jge` misses as an undefined enum no-op) are strictly
//!     rejected with `ERROR_INVALID_PARAMETER (87)` without modifying `property`.
//!   - Per-property payload slices copied into `data[0..16]` (untouched trailing
//!     bytes in `data` are preserved from the input buffer, matching retail
//!     copy-in / field-write / 20-byte copy-out):
//!     - `id == 0`: `0x114..0x124` (16 bytes, `curtain: [i32; 4]`)
//!     - `id == 1`: `0x124..0x134` (16 bytes, `super_curtain: [i32; 4]`)
//!     - `id == 2`: `0x134..0x13c` (8 bytes, `[rcz_width: u32, rcz_height: u32]`;
//!       trailing 8 bytes preserved)
//!     - `id == 3`: `0x10c` (4 bytes, `(aap_enabled != 0) as u32`; trailing 12
//!       bytes preserved)
//!     - `id == 4`: `0x13c..0x14c` (16 bytes)
//!     - `id == 5`: `0x14c..0x15c` (16 bytes)
//!     - `id == 6`: `0x15c..0x16c` (16 bytes)
//!     - `id == 7`: `0x110` (4 bytes, `gesture_only: u32`; trailing 12 bytes
//!       preserved)
//! - `win32kbase!RIMIDEPopulateExtendedPointerDeviceProperties` (`0x1fc674..0x1fc72a`):
//!   - For internal type `7` synthetic IDE Precision Touchpad devices, zeroes the
//!     entire 96-byte block `0x10c..0x16c` and sets `0x134 = 50 (0x32)` and
//!     `0x138 = 25 (0x19)`.
//! - Required HID usages for genuine guest Precision Touchpad recognition:
//!   - `RIMIDESetPointerDeviceType` (`0x1f8ac0`): TLC `(0x0D, 0x05)`
//!   - `RIMPopulatePointerDevice` (`0x1f1b8c`): X `(0x01, 0x30)` and Y
//!     `(0x01, 0x31)` with `logical_maximum > logical_minimum`
//!   - `RIMIsParallelDevice` (`0x181714`): Contact Identifier `(0x0D, 0x51)`
//!   - `RIMValidatePointerDevice` (`0x1f4250`): Tip Switch `(0x0D, 0x42)`
//!   - `RIMValidatePTPButtons` (`0x19e32c`): Confidence `(0x0D, 0x47)` plus
//!     either clickpad (`0x09/0x01` without `0x02`/`0x03`) or discrete
//!     left+right buttons (`0x09/0x02` and `0x09/0x03`).
//! - Export scope:
//!   - Only `win32u!NtUserGetExtendedPointerDeviceProperty` is declared in
//!     `db/wine12_exports.tsv` (`win32u.dll` ord `991`, `0x98d0` in Win11).
//!   - `user32!#1850` is intentionally NOT exported: ordinal `1850` is
//!     `GetKeyNameTextA` in Win10 `10240` (`reference-grafymqd/user32.dll`) and
//!     absent from `db/wine12_exports.tsv`.
//!   - No host handles, no bogus defaults, no downlevel or shell listener.

use super::ptp298::{self, PtpExtendedProperties};
use crate::kernel32::memory;
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use crate::user32::input::ext::UsageProperties;
use crate::user32::{input, set_error};
use std::mem::{offset_of, size_of};

const EXTENDED_PROPERTY_SIZE: usize = 20;

const HID_PAGE_GENERIC_DESKTOP: u16 = 0x01;
const HID_USAGE_X: u16 = 0x30;
const HID_USAGE_Y: u16 = 0x31;
const HID_PAGE_BUTTON: u16 = 0x09;
const HID_USAGE_BUTTON_1: u16 = 0x01;
const HID_USAGE_BUTTON_2: u16 = 0x02;
const HID_USAGE_BUTTON_3: u16 = 0x03;
const HID_PAGE_DIGITIZER: u16 = 0x0D;
const HID_USAGE_TIP_SWITCH: u16 = 0x42;
const HID_USAGE_CONFIDENCE: u16 = 0x47;
const HID_USAGE_CONTACT_ID: u16 = 0x51;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
struct ExtendedPointerDeviceProperty {
    id: u32,
    data: [u8; 16],
}

const _: () = {
    assert!(size_of::<ExtendedPointerDeviceProperty>() == EXTENDED_PROPERTY_SIZE);
    assert!(offset_of!(ExtendedPointerDeviceProperty, id) == 0);
    assert!(offset_of!(ExtendedPointerDeviceProperty, data) == 4);
};

#[inline]
fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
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

/// Validates that a guest-created `(0x0D, 0x05)` device's HID usages satisfy
/// retail Windows Precision Touchpad requirements (`win32kbase.sys` `0x181714`,
/// `0x1f1b8c`, `0x1f4250`, `0x19e32c`).
pub(crate) fn has_required_ptp_usages(usages: &[UsageProperties]) -> bool {
    let mut has_x = false;
    let mut has_y = false;
    let mut has_tip = false;
    let mut has_confidence = false;
    let mut has_contact_id = false;
    let mut has_btn1 = false;
    let mut has_btn2 = false;
    let mut has_btn3 = false;

    for u in usages {
        match (u.page, u.usage) {
            (HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X) if u.logical_maximum > u.logical_minimum => {
                has_x = true;
            }
            (HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y) if u.logical_maximum > u.logical_minimum => {
                has_y = true;
            }
            (HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH) => has_tip = true,
            (HID_PAGE_DIGITIZER, HID_USAGE_CONFIDENCE) => has_confidence = true,
            (HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID) => has_contact_id = true,
            (HID_PAGE_BUTTON, HID_USAGE_BUTTON_1) => has_btn1 = true,
            (HID_PAGE_BUTTON, HID_USAGE_BUTTON_2) => has_btn2 = true,
            (HID_PAGE_BUTTON, HID_USAGE_BUTTON_3) => has_btn3 = true,
            _ => {}
        }
    }

    let buttons_ok = (has_btn1 && !has_btn2 && !has_btn3) || (has_btn2 && has_btn3);
    has_x && has_y && has_tip && has_confidence && has_contact_id && buttons_ok
}

/// Encodes one extended property (`0..=7`) from per-device `PtpExtendedProperties`
/// into `raw[4..20]`, preserving any untouched trailing bytes in `raw[4..20]`
/// exactly like retail `RIMGetExtendedPointerDeviceProperty` (`0x1fc578`).
fn apply_extended_property(
    id: u32,
    ext: &PtpExtendedProperties,
    raw: &mut [u8; EXTENDED_PROPERTY_SIZE],
) -> bool {
    match id {
        0 => {
            for (i, v) in ext.curtain.iter().enumerate() {
                let off = 4 + i * 4;
                raw[off..off + 4].copy_from_slice(&v.to_le_bytes());
            }
            true
        }
        1 => {
            for (i, v) in ext.super_curtain.iter().enumerate() {
                let off = 4 + i * 4;
                raw[off..off + 4].copy_from_slice(&v.to_le_bytes());
            }
            true
        }
        2 => {
            raw[4..8].copy_from_slice(&ext.rcz_width.to_le_bytes());
            raw[8..12].copy_from_slice(&ext.rcz_height.to_le_bytes());
            true
        }
        3 => {
            let norm: u32 = u32::from(ext.aap_enabled != 0);
            raw[4..8].copy_from_slice(&norm.to_le_bytes());
            true
        }
        4 => {
            raw[4..20].copy_from_slice(&ext.prop4);
            true
        }
        5 => {
            raw[4..20].copy_from_slice(&ext.prop5);
            true
        }
        6 => {
            raw[4..20].copy_from_slice(&ext.prop6);
            true
        }
        7 => {
            raw[4..8].copy_from_slice(&ext.gesture_only.to_le_bytes());
            true
        }
        _ => false,
    }
}

/// Queries a 20-byte extended pointer device property for a genuine live
/// guest-created Precision Touchpad (`win32kbase.sys` `0x1d37c0`,
/// `ValidateProperty` `0x1fc524`, `RIMGetExtendedPointerDeviceProperty`
/// `0x1fc578`, `RIMIDEPopulateExtendedPointerDeviceProperties` `0x1fc674`).
pub unsafe extern "win64" fn NtUserGetExtendedPointerDeviceProperty(
    device: HANDLE,
    property: *mut u8,
) -> BOOL {
    // Retail 0x1d37ed..0x1d37fc: NULL property is rejected before device lookup.
    if property.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let handle = device as usize;
    if handle == 0 {
        return fail(err::ERROR_INVALID_HANDLE);
    }

    if let Some(dev) = ptp298::live_ptp_device(handle) {
        if dev.live.upgrade().is_none() {
            return fail(err::ERROR_INVALID_HANDLE);
        }
        // An incomplete (0x0D, 0x05) synthetic HID device that does not satisfy
        // required PTP usages is a live non-pointer device (`0xc8 & 0x80 == 0`):
        // retail 0x1d381b..0x1d3824 rejects with ERROR_INVALID_PARAMETER before
        // probing `property`.
        if !has_required_ptp_usages(&dev.usages) {
            return fail(err::ERROR_INVALID_PARAMETER);
        }

        let mut buf = [0u8; EXTENDED_PROPERTY_SIZE];
        if !read_guest_exact(property as *const u8, &mut buf) {
            return fail(err::ERROR_NOACCESS);
        }
        if dev.live.upgrade().is_none() {
            return fail(err::ERROR_INVALID_HANDLE);
        }

        let id = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if !apply_extended_property(id, &dev.extended, &mut buf) {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        if dev.live.upgrade().is_none() {
            return fail(err::ERROR_INVALID_HANDLE);
        }
        if !write_guest_exact(property, &buf) {
            return fail(err::ERROR_NOACCESS);
        }
        return TRUE;
    }

    if input::is_touch_or_pen_source(handle) {
        // Retail 0x1d3825..0x1d386a: live non-PTP pointer device (e.g. touch/pen)
        // probes/reads `property` first, then fails ValidateProperty (type != 7).
        let mut buf = [0u8; EXTENDED_PROPERTY_SIZE];
        if !read_guest_exact(property as *const u8, &mut buf) {
            return fail(err::ERROR_NOACCESS);
        }
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    if input::resolve_raw_input_device(handle).is_some() {
        // Retail 0x1d381b..0x1d3824: live non-pointer input device (mouse/kbd/HID).
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    fail(err::ERROR_INVALID_HANDLE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
    };
    use crate::teb;
    use crate::types::INVALID_HANDLE_VALUE;
    use crate::user32::input::ext::{initialize_input_device_injection, remove_input_device};
    use crate::user32::input::{CreateSyntheticPointerDevice, DestroySyntheticPointerDevice};
    use std::ffi::c_void;
    use std::ptr::null_mut;

    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;
    const HID_USAGE_TOUCH_PAD: u16 = 0x05;
    const HID_USAGE_CONTACT_COUNT_MAX: u16 = 0x55;
    const PT_TOUCH: u32 = 2;
    const PT_PEN: u32 = 3;

    struct InputDeviceGuard(usize);
    impl Drop for InputDeviceGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                let _ = remove_input_device(self.0);
            }
        }
    }

    struct PointerDeviceGuard(usize);
    impl Drop for PointerDeviceGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe { DestroySyntheticPointerDevice(self.0) };
            }
        }
    }

    struct VmGuard(*mut c_void);
    impl Drop for VmGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = VirtualFree(self.0, 0, MEM_RELEASE);
                }
            }
        }
    }

    fn usage(page: u16, usage: u16, lo: i32, hi: i32) -> UsageProperties {
        UsageProperties {
            level: 1,
            page,
            usage,
            logical_minimum: lo,
            logical_maximum: hi,
            unit: 0,
            exponent: 0,
            count: 1,
            physical_minimum: lo,
            physical_maximum: hi,
        }
    }

    fn clickpad_usages() -> Vec<UsageProperties> {
        vec![
            usage(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 0, 1200),
            usage(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 0, 800),
            usage(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 0, 1),
            usage(HID_PAGE_DIGITIZER, HID_USAGE_CONFIDENCE, 0, 1),
            usage(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 0, 5),
            usage(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 1, 5),
            usage(HID_PAGE_BUTTON, HID_USAGE_BUTTON_1, 0, 1),
        ]
    }

    fn discrete_button_usages() -> Vec<UsageProperties> {
        vec![
            usage(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_X, 0, 1600),
            usage(HID_PAGE_GENERIC_DESKTOP, HID_USAGE_Y, 0, 900),
            usage(HID_PAGE_DIGITIZER, HID_USAGE_TIP_SWITCH, 0, 1),
            usage(HID_PAGE_DIGITIZER, HID_USAGE_CONFIDENCE, 0, 1),
            usage(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_ID, 0, 4),
            usage(HID_PAGE_DIGITIZER, HID_USAGE_CONTACT_COUNT_MAX, 1, 4),
            usage(HID_PAGE_BUTTON, HID_USAGE_BUTTON_2, 0, 1),
            usage(HID_PAGE_BUTTON, HID_USAGE_BUTTON_3, 0, 1),
        ]
    }

    unsafe fn create_ptp(usages: &[UsageProperties]) -> InputDeviceGuard {
        let mut h: HANDLE = null_mut();
        assert_eq!(
            initialize_input_device_injection(
                HID_PAGE_DIGITIZER,
                HID_USAGE_TOUCH_PAD,
                usages.as_ptr(),
                usages.len() as u32,
                null_mut(),
                3,
                &mut h,
            ),
            TRUE
        );
        assert!(!h.is_null());
        InputDeviceGuard(h as usize)
    }

    fn rd_u32(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    #[test]
    fn export_binding_and_no_unproven_user32_ordinal() {
        let f: unsafe extern "win64" fn(HANDLE, *mut u8) -> BOOL =
            NtUserGetExtendedPointerDeviceProperty;
        assert_eq!(
            crate::lookup("win32u.dll", "NtUserGetExtendedPointerDeviceProperty"),
            Some(f as *const ())
        );
        assert_eq!(
            crate::lookup("user32.dll", "GetExtendedPointerDeviceProperty"),
            None
        );
    }

    #[test]
    fn required_ptp_hid_usage_validation_matches_retail_rules() {
        assert!(has_required_ptp_usages(&clickpad_usages()));
        assert!(has_required_ptp_usages(&discrete_button_usages()));

        // Missing Confidence (0x0D/0x47)
        let mut missing_conf = clickpad_usages();
        missing_conf.retain(|u| !(u.page == HID_PAGE_DIGITIZER && u.usage == HID_USAGE_CONFIDENCE));
        assert!(!has_required_ptp_usages(&missing_conf));

        // Missing Contact ID (0x0D/0x51)
        let mut missing_cid = clickpad_usages();
        missing_cid.retain(|u| !(u.page == HID_PAGE_DIGITIZER && u.usage == HID_USAGE_CONTACT_ID));
        assert!(!has_required_ptp_usages(&missing_cid));

        // Missing Tip Switch (0x0D/0x42)
        let mut missing_tip = clickpad_usages();
        missing_tip.retain(|u| !(u.page == HID_PAGE_DIGITIZER && u.usage == HID_USAGE_TIP_SWITCH));
        assert!(!has_required_ptp_usages(&missing_tip));

        // Missing Buttons
        let mut missing_btn = clickpad_usages();
        missing_btn.retain(|u| u.page != HID_PAGE_BUTTON);
        assert!(!has_required_ptp_usages(&missing_btn));

        // Button 1 + Button 2 without Button 3 -> rejected by RIMValidatePTPButtons
        let mut bad_btn = clickpad_usages();
        bad_btn.push(usage(HID_PAGE_BUTTON, HID_USAGE_BUTTON_2, 0, 1));
        assert!(!has_required_ptp_usages(&bad_btn));

        // Zero-span X axis -> rejected
        let mut flat_x = clickpad_usages();
        flat_x[0].logical_maximum = flat_x[0].logical_minimum;
        assert!(!has_required_ptp_usages(&flat_x));
    }

    #[test]
    fn positive_extended_properties_unaligned_and_per_device_state() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let dev_a = create_ptp(&clickpad_usages());
            let dev_b = create_ptp(&discrete_button_usages());

            // Verify retail RIMIDEPopulateExtendedPointerDeviceProperties defaults
            // across all 8 IDs (0..=7) at unaligned offsets (+1, +2, +3) with
            // guard sentinels and trailing-byte preservation.
            for (idx, align_off) in [1usize, 2, 3, 1, 2, 3, 1, 2].into_iter().enumerate() {
                let id = idx as u32;
                let mut raw = [0xA5u8; EXTENDED_PROPERTY_SIZE + 8];
                let slice = &mut raw[align_off..align_off + EXTENDED_PROPERTY_SIZE];
                slice.fill(0x5Au8);
                slice[0..4].copy_from_slice(&id.to_le_bytes());

                let cookie = 0x3150_0000 + id;
                teb::set_last_error(cookie);
                assert_eq!(
                    NtUserGetExtendedPointerDeviceProperty(
                        dev_a.0 as HANDLE,
                        raw.as_mut_ptr().add(align_off),
                    ),
                    TRUE
                );
                assert_eq!(teb::last_error(), cookie);
                // Adjacent guard bytes untouched.
                assert_eq!(raw[align_off - 1], 0xA5);
                assert_eq!(raw[align_off + EXTENDED_PROPERTY_SIZE], 0xA5);

                let out = &raw[align_off..align_off + EXTENDED_PROPERTY_SIZE];
                assert_eq!(rd_u32(out, 0), id);
                match id {
                    0 | 1 | 4 | 5 | 6 => assert_eq!(&out[4..20], &[0u8; 16]),
                    2 => {
                        assert_eq!((rd_u32(out, 4), rd_u32(out, 8)), (50, 25));
                        assert_eq!(&out[12..20], &[0x5Au8; 8]);
                    }
                    3 | 7 => {
                        assert_eq!(rd_u32(out, 4), 0);
                        assert_eq!(&out[8..20], &[0x5Au8; 12]);
                    }
                    _ => unreachable!(),
                }
            }

            // Distinct per-device extended property state on dev_a vs dev_b.
            let custom_a = PtpExtendedProperties {
                curtain: [10, 20, 30, 40],
                super_curtain: [101, 102, 103, 104],
                rcz_width: 44,
                rcz_height: 18,
                aap_enabled: 7, // must normalize to 1 on readback
                prop4: [0x11; 16],
                prop5: [0x22; 16],
                prop6: [0x33; 16],
                gesture_only: 0x0001_0002,
            };
            let custom_b = PtpExtendedProperties {
                curtain: [-5, 6, -7, 8],
                super_curtain: [201, 202, 203, 204],
                rcz_width: 60,
                rcz_height: 30,
                aap_enabled: 0,
                prop4: [0x44; 16],
                prop5: [0x55; 16],
                prop6: [0x66; 16],
                gesture_only: 1,
            };
            assert!(ptp298::set_ptp_extended_for_test(dev_a.0, custom_a));
            assert!(ptp298::set_ptp_extended_for_test(dev_b.0, custom_b));

            let query = |h: usize, id: u32| -> [u8; 20] {
                let mut b = [0xCCu8; 20];
                b[0..4].copy_from_slice(&id.to_le_bytes());
                assert_eq!(
                    NtUserGetExtendedPointerDeviceProperty(h as HANDLE, b.as_mut_ptr()),
                    TRUE
                );
                b
            };

            let a0 = query(dev_a.0, 0);
            assert_eq!(
                [
                    rd_u32(&a0, 4) as i32,
                    rd_u32(&a0, 8) as i32,
                    rd_u32(&a0, 12) as i32,
                    rd_u32(&a0, 16) as i32
                ],
                [10, 20, 30, 40]
            );
            let b0 = query(dev_b.0, 0);
            assert_eq!(
                [
                    rd_u32(&b0, 4) as i32,
                    rd_u32(&b0, 8) as i32,
                    rd_u32(&b0, 12) as i32,
                    rd_u32(&b0, 16) as i32
                ],
                [-5, 6, -7, 8]
            );
            let a1 = query(dev_a.0, 1);
            assert_eq!(
                [
                    rd_u32(&a1, 4) as i32,
                    rd_u32(&a1, 8) as i32,
                    rd_u32(&a1, 12) as i32,
                    rd_u32(&a1, 16) as i32
                ],
                [101, 102, 103, 104]
            );
            let a2 = query(dev_a.0, 2);
            assert_eq!((rd_u32(&a2, 4), rd_u32(&a2, 8)), (44, 18));
            assert_eq!(&a2[12..20], &[0xCCu8; 8]);
            let b2 = query(dev_b.0, 2);
            assert_eq!((rd_u32(&b2, 4), rd_u32(&b2, 8)), (60, 30));
            let a3 = query(dev_a.0, 3);
            assert_eq!(rd_u32(&a3, 4), 1);
            assert_eq!(&a3[8..20], &[0xCCu8; 12]);
            let b3 = query(dev_b.0, 3);
            assert_eq!(rd_u32(&b3, 4), 0);
            assert_eq!(&query(dev_a.0, 4)[4..20], &[0x11u8; 16]);
            assert_eq!(&query(dev_b.0, 4)[4..20], &[0x44u8; 16]);
            assert_eq!(&query(dev_a.0, 5)[4..20], &[0x22u8; 16]);
            assert_eq!(&query(dev_b.0, 5)[4..20], &[0x55u8; 16]);
            assert_eq!(&query(dev_a.0, 6)[4..20], &[0x33u8; 16]);
            assert_eq!(&query(dev_b.0, 6)[4..20], &[0x66u8; 16]);
            let a7 = query(dev_a.0, 7);
            assert_eq!(rd_u32(&a7, 4), 0x0001_0002);
            assert_eq!(&a7[8..20], &[0xCCu8; 12]);
            let b7 = query(dev_b.0, 7);
            assert_eq!(rd_u32(&b7, 4), 1);

            // Lifetime of dev_a ends immediately upon remove_input_device while dev_b stays live.
            let handle_a = dev_a.0;
            drop(dev_a);
            let mut stale = [0xEEu8; 20];
            stale[0..4].copy_from_slice(&2u32.to_le_bytes());
            assert_eq!(
                NtUserGetExtendedPointerDeviceProperty(handle_a as HANDLE, stale.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(&stale[4..20], &[0xEEu8; 16]);
            assert_eq!(rd_u32(&query(dev_b.0, 2), 4), 60);
        }
    }

    #[test]
    fn negative_handles_non_ptp_devices_invalid_ids_and_16k_guard_pages() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let ptp = create_ptp(&clickpad_usages());
            let mut missing_conf = clickpad_usages();
            missing_conf
                .retain(|u| !(u.page == HID_PAGE_DIGITIZER && u.usage == HID_USAGE_CONFIDENCE));
            let incomplete_ptp = create_ptp(&missing_conf);
            let touch = PointerDeviceGuard(CreateSyntheticPointerDevice(PT_TOUCH, 2, 3));
            let pen = PointerDeviceGuard(CreateSyntheticPointerDevice(PT_PEN, 1, 3));
            assert_ne!(touch.0, 0);
            assert_ne!(pen.0, 0);

            // NULL property checked before device validation.
            assert_eq!(
                NtUserGetExtendedPointerDeviceProperty(null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtUserGetExtendedPointerDeviceProperty(ptp.0 as HANDLE, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid/unknown handles -> ERROR_INVALID_HANDLE, buffer untouched.
            let mut buf = [0x77u8; 20];
            buf[0..4].copy_from_slice(&2u32.to_le_bytes());
            for bad_h in [null_mut(), 0x5B00_FFF0usize as HANDLE] {
                assert_eq!(
                    NtUserGetExtendedPointerDeviceProperty(bad_h, buf.as_mut_ptr()),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(&buf[4..20], &[0x77u8; 16]);
            }

            // InitializeTouchInjection publishes the process-wide touch source
            // under (HANDLE)-1. Other tests may already have initialized it.
            let sentinel_error = if input::is_touch_or_pen_source(usize::MAX) {
                err::ERROR_INVALID_PARAMETER
            } else {
                err::ERROR_INVALID_HANDLE
            };
            assert_eq!(
                NtUserGetExtendedPointerDeviceProperty(INVALID_HANDLE_VALUE, buf.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), sentinel_error);
            assert_eq!(&buf[4..20], &[0x77u8; 16]);

            // Live non-PTP devices (touch, pen, mouse, keyboard, incomplete PTP) -> ERROR_INVALID_PARAMETER.
            for non_ptp in [
                touch.0 as HANDLE,
                pen.0 as HANDLE,
                input::FAKE_MOUSE_DEVICE as HANDLE,
                input::FAKE_KEYBOARD_DEVICE as HANDLE,
                incomplete_ptp.0 as HANDLE,
            ] {
                assert_eq!(
                    NtUserGetExtendedPointerDeviceProperty(non_ptp, buf.as_mut_ptr()),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(&buf[4..20], &[0x77u8; 16]);
            }

            // Out-of-range property IDs on live PTP -> ERROR_INVALID_PARAMETER, buffer untouched.
            for bad_id in [8u32, 9, 0x100, 0x7FFF_FFFF, u32::MAX] {
                buf[0..4].copy_from_slice(&bad_id.to_le_bytes());
                buf[4..20].fill(0x77);
                assert_eq!(
                    NtUserGetExtendedPointerDeviceProperty(ptp.0 as HANDLE, buf.as_mut_ptr()),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(&buf[4..20], &[0x77u8; 16]);
            }

            // Low address -> ERROR_NOACCESS.
            assert_eq!(
                NtUserGetExtendedPointerDeviceProperty(ptp.0 as HANDLE, 0x1000usize as *mut u8),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // 16 KiB guard pages: PAGE_NOACCESS, PAGE_GUARD, and PAGE_READONLY.
            let base = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let _vm = VmGuard(base);
            let region = base as *mut u8;
            std::ptr::write_bytes(region, 0xCC, PAGE_STRIDE);

            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let straddle_unaligned = region.add(PAGE_STRIDE - 11);
            straddle_unaligned.cast::<u32>().write_unaligned(2);
            assert_eq!(
                NtUserGetExtendedPointerDeviceProperty(ptp.0 as HANDLE, straddle_unaligned),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                NtUserGetExtendedPointerDeviceProperty(touch.0 as HANDLE, straddle_unaligned),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // PAGE_GUARD straddle -> ERROR_NOACCESS.
            assert_eq!(
                VirtualProtect(
                    region.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot,
                ),
                TRUE
            );
            assert_eq!(
                NtUserGetExtendedPointerDeviceProperty(ptp.0 as HANDLE, straddle_unaligned),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // PAGE_READONLY full 20-byte buffer (unaligned +1): readable on input,
            // fails on writeback with ERROR_NOACCESS.
            region.add(1).cast::<u32>().write_unaligned(2);
            assert_eq!(
                VirtualProtect(region.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(
                NtUserGetExtendedPointerDeviceProperty(ptp.0 as HANDLE, region.add(1)),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        }
    }
}
