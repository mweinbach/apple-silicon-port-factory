//! Verified raw-only guest-local `win32u` generic HID injection syscalls
//! (`NtUserInitializeGenericHidInjection`, `NtUserInjectGenericHidInput`) and
//! matching `user32` tail-call forwarders (`InitializeGenericHidInjection`,
//! `InjectGenericHidInput`).
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `win32kbase.sys`
//! (`ImageBase 0x1c0000000`, matching PDB `6D76500C9E5AA59812CC93815DB95EA21`)
//! and retail `user32.dll` (`ImageBase 0x180000000`):
//! - `user32.dll!InitializeGenericHidInjection` (`0x73c60`): direct tail-call
//!   forwarder `jmp [__imp_win32u!NtUserInitializeGenericHidInjection]`.
//! - `user32.dll!InjectGenericHidInput` (`0x73ca0`): direct tail-call
//!   forwarder `jmp [__imp_win32u!NtUserInjectGenericHidInput]`.
//! - `win32kbase.sys!NtUserInitializeGenericHidInjection` (`0x190760..0x190c23`):
//!   - 2 Win64 arguments: `(const void *info /* %rcx */, HANDLE *outDevice /* %rdx */) -> BOOL`.
//!   - Checks `RIMIDECheckCurrentProcessForInjectionCapability` (`0x190c2c`),
//!     which calls `RtlCapabilityCheck(NULL, L"inputInjection", &hasCap)`.
//!     Non-AppContainer desktop processes on an interactive window station pass;
//!     AppContainer tokens without `inputInjection` or non-interactive stations
//!     fail with `ERROR_ACCESS_DENIED` (`5`).
//!   - Copies 64 (`0x40`) bytes from `info` under SEH scope 0 (`0x19092f..0x190b2c`,
//!     filter `0x25520a` -> `SetLastNtError`), enforcing native 4-byte alignment
//!     (`ExRaiseDatatypeMisalignment` -> `ERROR_NOACCESS = 998`) and readable user
//!     memory (`STATUS_ACCESS_VIOLATION` -> `ERROR_NOACCESS = 998`).
//!   - Verified fields read from the `0x40`-byte descriptor in
//!     `NtUserInitializeGenericHidInjection` (`0x190760`),
//!     `RIMIDE_CreateGenericHidDevice` (`0x1bbbd4`),
//!     `RIMIDECreatePseudoHIDDevice` (`0x1f95b8`), and `RIMCreateDev` (`0x1e5a0c`):
//!     - `+0x18` (`u64`): optional parent/source RIM device `HANDLE` (passed to
//!       `RawInputManagerDeviceObjectResolveHandle` in `RIMCreateDev` `+0x1e5bf7`).
//!     - `+0x20` (`*const u8`): raw USB HID Report Descriptor pointer (native
//!       4-byte alignment + readable user probe when length != 0 -> `ERROR_NOACCESS`;
//!       unreadable descriptor -> `ERROR_NOACCESS = 998`).
//!     - `+0x28` (`u16`): raw USB HID Report Descriptor length in bytes
//!       (0 -> `HidP_GetCollectionDescription` fails -> `ERROR_INVALID_PARAMETER`).
//!     - `+0x30` (`*const u8`) / `+0x38` (`u16`): optional feature report buffer
//!       and length used solely by `RIMIDE_CreateGenericHidDevice` (`0x1bbc3b`)
//!       to query Digitizer `ContactCountMaximum` (`UsagePage 0x0D`, `Usage 0x55`).
//!     - `+0x00..+0x18`, `+0x2a..+0x30`, `+0x3a..+0x40`: not read in `26100.863`.
//!   - `RIMIDECreateHIDDesc` (`0x1253c8..0x1254a2`) requires `HidP_GetCaps` to
//!     succeed with non-zero `InputReportByteLength` (`+0x14` in `HIDP_CAPS`),
//!     else fails with `ERROR_INVALID_PARAMETER`.
//!   - Writes 8-byte `HANDLE` to `*outDevice` under SEH scope 1 (`0x190b5d..0x190b7e`,
//!     filter `0x25523c` -> `SetLastNtError` -> `ERROR_NOACCESS = 998`; no alignment
//!     requirement on `outDevice`). Preserves `LastError` on success.
//! - `win32kbase.sys!NtUserInjectGenericHidInput` (`0xe8de0..0xe95fc`):
//!   - 3 Win64 arguments: `(HANDLE device /* %rcx */, const BYTE *report /* %rdx */, UINT32 reportSize /* %r8d */) -> BOOL`.
//!   - Rejects `reportSize == 0` with `ERROR_INVALID_PARAMETER` (`87`).
//!   - Resolves `device` (`ERROR_INVALID_HANDLE = 6` if null, unknown, or removed).
//!   - Checks `ApiSetEditionIsRIMInjectionBlocked` (`0xe9a58`) -> `ERROR_ACCESS_DENIED` (`5`).
//!   - Enforces exact `reportSize == caps.InputReportByteLength` (`0xe8f48..0xe8f57`)
//!     -> `ERROR_INVALID_PARAMETER` (`87`).
//!   - Calls `RIMIDE_InjectGenericHidInput` (`0xe9604..0xe9842`), which probes
//!     `report` (native 4-byte alignment + readable for `reportSize` bytes under SEH
//!     `0xe96bc..0xe9723`, converting any access/alignment fault to
//!     `STATUS_INVALID_PARAMETER` -> `ERROR_INVALID_PARAMETER = 87`) and delivers
//!     the raw input report buffer to RIM. Preserves `LastError` on success.
//!
//! # Verified raw-only guest-local scope & documented limits
//! - Strictly guest-local: delivers `RIM_TYPEHID` `WM_INPUT` records via
//!   `super::deliver_synthetic_hid_raw` to matching guest `RegisterRawInputDevices`
//!   listeners only. Never opens host HID/IOKit services or emits host events.
//! - Restricts all unverified/unsupported `info` fields (`+0x00..+0x20` including
//!   source RIM handle `+0x18`, `+0x2a..+0x40` including digitizer feature report
//!   `+0x30`/`+0x38`) to zero (`ERROR_NOT_SUPPORTED = 50` if nonzero).
//! - Parses the raw USB HID Report Descriptor with `crate::misc::hid::parse::parse`
//!   and accepts single top-level Application collections on vendor-defined usage
//!   pages (`0xFF00..=0xFFFF`) with non-zero usage and non-zero input report payload
//!   only. Non-vendor pages (including Digitizer/pointer `0x0D` and Generic Desktop
//!   mouse/keyboard `0x01`) and multi-TLC descriptors fail honestly with
//!   `ERROR_NOT_SUPPORTED` (`50`).
//! - Device handles are allocated in a disjoint range (`0x5c00_0000`, stride `4`),
//!   preserve handle identity in `RAWINPUTHEADER.hDevice`, and are torn down via
//!   `remove_input_device` (shared by `NtUserRemoveInjectionDevice` /
//!   `DestroySyntheticPointerDevice`).

use super::groups;
use crate::handles;
use crate::kernel32::memory;
use crate::misc::hid::parse::{self, HIDP_INPUT};
use crate::ntdll::{NtClose, NtOpenProcessToken, NtQueryInformationToken};
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use crate::user32::{e, guest, misc, set_error};
use std::collections::HashMap;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const GENERIC_HID_INFO_SIZE: usize = 0x40;
const INFO_DESC_PTR_OFF: usize = 0x20;
const INFO_DESC_LEN_OFF: usize = 0x28;

const VENDOR_USAGE_PAGE_MIN: u16 = 0xFF00;
const VENDOR_USAGE_PAGE_MAX: u16 = 0xFFFF;
const HID_COLLECTION_APPLICATION: u8 = 0x01;

const MAX_GENERIC_HID_DEVICES: usize = 64;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_IS_APP_CONTAINER: u32 = 29;

struct GenericHidDevice {
    usage_page: u16,
    usage: u16,
    input_report_len: u16,
    live: Arc<()>,
}

// Disjoint from `0x3000_0000` (HID), `0x5a00_0000` (synthetic pointer),
// and `0x5b00_0000` (synthetic input devices in `user32::input::ext`).
static NEXT_GENERIC_HID_DEVICE: AtomicUsize = AtomicUsize::new(0x5c00_0000);
static GENERIC_HID_DEVICES: OnceLock<Mutex<HashMap<usize, GenericHidDevice>>> = OnceLock::new();

fn generic_hid_devices() -> &'static Mutex<HashMap<usize, GenericHidDevice>> {
    GENERIC_HID_DEVICES.get_or_init(Default::default)
}

#[inline]
fn fail_bool(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

/// Checks the `RIMIDECheckCurrentProcessForInjectionCapability` (`win32kbase.sys`
/// `0x190c2c`) and interactive window-station gates without bypassing permissions:
/// desktop (non-AppContainer) processes on an interactive station are permitted;
/// AppContainer tokens (`TokenIsAppContainer != 0`) lack `inputInjection` in this
/// runtime and are denied with `ERROR_ACCESS_DENIED`.
unsafe fn has_injection_capability() -> bool {
    if !misc::station::on_interactive_station() {
        return false;
    }
    let mut token: HANDLE = null_mut();
    if NtOpenProcessToken(handles::CURRENT_PROCESS, TOKEN_QUERY, &mut token) < 0 {
        return false;
    }
    let mut is_app_container: u32 = 0;
    let mut ret_len: u32 = 0;
    let st = NtQueryInformationToken(
        token,
        TOKEN_IS_APP_CONTAINER,
        (&mut is_app_container as *mut u32).cast::<u8>(),
        size_of::<u32>() as u32,
        &mut ret_len,
    );
    let _ = NtClose(token);
    st >= 0 && is_app_container == 0
}

unsafe fn read_guest_exact(ptr: *const u8, dst: &mut [u8]) -> bool {
    if dst.is_empty() {
        return true;
    }
    !ptr.is_null()
        && guest::valid(ptr as usize, dst.len(), false)
        && memory::read_guest_io_bytes(ptr, dst).is_ok()
}

unsafe fn write_guest_exact(ptr: *mut u8, src: &[u8]) -> bool {
    if src.is_empty() {
        return true;
    }
    !ptr.is_null()
        && guest::valid(ptr as usize, src.len(), true)
        && memory::write_guest_io_bytes(ptr, src).is_ok()
}

/// Validates USB HID 1.11 item framing, balanced Collection/End Collection and
/// Push/Pop nesting, Application top-level collection type, and single-TLC scope
/// before running `hid::parse::parse`.
fn validate_descriptor_structure(desc: &[u8]) -> Result<(), u32> {
    if desc.is_empty() {
        return Err(e::INVALID_PARAMETER);
    }
    let mut i = 0usize;
    let mut collection_depth = 0usize;
    let mut push_depth = 0usize;
    let mut tlc_count = 0usize;
    while i < desc.len() {
        let prefix = desc[i];
        i += 1;
        if prefix == 0xFE {
            if i + 2 > desc.len() {
                return Err(e::INVALID_PARAMETER);
            }
            let data_len = desc[i] as usize;
            if data_len > desc.len() - i - 2 {
                return Err(e::INVALID_PARAMETER);
            }
            i += 2 + data_len;
            continue;
        }
        let size = match prefix & 3 {
            3 => 4,
            s => s as usize,
        };
        if i + size > desc.len() {
            return Err(e::INVALID_PARAMETER);
        }
        let mut val = 0u32;
        for k in 0..size {
            val |= (desc[i + k] as u32) << (8 * k);
        }
        i += size;
        let kind = (prefix >> 2) & 3;
        let tag = prefix >> 4;
        match kind {
            0 => match tag {
                0x8 | 0x9 | 0xB => {
                    if collection_depth == 0 {
                        return Err(e::INVALID_PARAMETER);
                    }
                }
                0xA => {
                    if collection_depth == 0 {
                        tlc_count += 1;
                        if val != u32::from(HID_COLLECTION_APPLICATION) {
                            return Err(e::INVALID_PARAMETER);
                        }
                    }
                    collection_depth += 1;
                }
                0xC => {
                    if collection_depth == 0 {
                        return Err(e::INVALID_PARAMETER);
                    }
                    collection_depth -= 1;
                }
                _ => return Err(e::INVALID_PARAMETER),
            },
            1 => match tag {
                0xA if push_depth >= 64 => return Err(e::NOT_SUPPORTED),
                0xA => push_depth += 1,
                0xB => {
                    if push_depth == 0 {
                        return Err(e::INVALID_PARAMETER);
                    }
                    push_depth -= 1;
                }
                0xC..=0xF => return Err(e::NOT_SUPPORTED),
                _ => {}
            },
            2 => {}
            _ => return Err(e::INVALID_PARAMETER),
        }
    }
    if collection_depth != 0 || push_depth != 0 || tlc_count == 0 {
        return Err(e::INVALID_PARAMETER);
    }
    if tlc_count > 1 {
        return Err(e::NOT_SUPPORTED);
    }
    Ok(())
}

/// Initializes a guest-local raw-only generic HID injection device from a
/// 64-byte (`0x40`) descriptor header and writes its handle to `out_device`
/// (`win32kbase.sys` `0x190760`, `user32.dll` `0x73c60`).
pub unsafe extern "win64" fn NtUserInitializeGenericHidInjection(
    info: *const u8,
    out_device: *mut HANDLE,
) -> BOOL {
    if !has_injection_capability() {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }

    // Retail `NtUserInitializeGenericHidInjection` (`0x190944..0x190997`) probes
    // `info` for 4-byte native alignment and 0x40 readable bytes under SEH scope 0.
    if (info as usize) & 3 != 0 {
        return fail_bool(e::NOACCESS);
    }
    let mut raw = [0u8; GENERIC_HID_INFO_SIZE];
    if !read_guest_exact(info, &mut raw) {
        return fail_bool(e::NOACCESS);
    }

    // Restrict every unverified (`+0x00..+0x18`, `+0x2a..+0x30`, `+0x3a..+0x40`)
    // and unsupported verified (`+0x18` source RIM handle, `+0x30`/`+0x38`
    // digitizer feature report) field to zero.
    if raw[..INFO_DESC_PTR_OFF].iter().any(|&b| b != 0)
        || raw[INFO_DESC_LEN_OFF + 2..].iter().any(|&b| b != 0)
    {
        return fail_bool(e::NOT_SUPPORTED);
    }

    let desc_ptr = u64::from_le_bytes(
        raw[INFO_DESC_PTR_OFF..INFO_DESC_PTR_OFF + 8]
            .try_into()
            .unwrap(),
    ) as usize;
    let desc_len = u16::from_le_bytes(
        raw[INFO_DESC_LEN_OFF..INFO_DESC_LEN_OFF + 2]
            .try_into()
            .unwrap(),
    );

    if desc_len == 0 {
        return fail_bool(e::INVALID_PARAMETER);
    }
    // Retail `0x190a30..0x190acc` probes the descriptor buffer for native 4-byte
    // alignment and `desc_len` readable bytes under SEH scope 0 (`ERROR_NOACCESS`).
    if desc_ptr & 3 != 0 {
        return fail_bool(e::NOACCESS);
    }
    let mut desc = vec![0u8; desc_len as usize];
    if !read_guest_exact(desc_ptr as *const u8, &mut desc) {
        return fail_bool(e::NOACCESS);
    }

    if let Err(code) = validate_descriptor_structure(&desc) {
        return fail_bool(code);
    }
    let Ok(caps) = parse::parse(&desc) else {
        return fail_bool(e::INVALID_PARAMETER);
    };
    if caps.usage_page == 0 || caps.usage == 0 {
        return fail_bool(e::INVALID_PARAMETER);
    }

    let input_report_len = caps.report_len[HIDP_INPUT];
    let has_input_bits = caps
        .report_bits
        .iter()
        .any(|(&(ty, _), &bits)| ty == HIDP_INPUT && bits > 0);
    if input_report_len == 0 || !has_input_bits {
        return fail_bool(e::INVALID_PARAMETER);
    }
    if caps.uses_report_ids && caps.report_bits.contains_key(&(HIDP_INPUT, 0)) {
        return fail_bool(e::INVALID_PARAMETER);
    }

    // Raw-only vendor-defined HID report pages (`0xFF00..=0xFFFF`) only;
    // reject Digitizer/pointer (`0x0D`) and standard HID pages honestly.
    if !(VENDOR_USAGE_PAGE_MIN..=VENDOR_USAGE_PAGE_MAX).contains(&caps.usage_page) {
        return fail_bool(e::NOT_SUPPORTED);
    }

    // Validate `*out_device` before mutating the table (no alignment requirement
    // in retail `0x190b5d..0x190b76`; clean up if write fails).
    if out_device.is_null() || !guest::valid(out_device as usize, size_of::<HANDLE>(), true) {
        return fail_bool(e::NOACCESS);
    }

    let mut table = generic_hid_devices()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if table.len() >= MAX_GENERIC_HID_DEVICES {
        return fail_bool(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let Ok(id) = NEXT_GENERIC_HID_DEVICE.fetch_update(Ordering::Relaxed, Ordering::Relaxed,
        |id| (id < 0x5d00_0000).then_some(id + 4)) else {
        return fail_bool(err::ERROR_NOT_ENOUGH_MEMORY);
    };
    table.insert(
        id,
        GenericHidDevice {
            usage_page: caps.usage_page,
            usage: caps.usage,
            input_report_len,
            live: Arc::new(()),
        },
    );
    drop(table);

    if !write_guest_exact(out_device.cast::<u8>(), &(id as u64).to_le_bytes()) {
        let _ = remove_input_device(id);
        return fail_bool(e::NOACCESS);
    }
    TRUE
}

/// Injects one raw HID input report into a live guest-local generic HID
/// injection device (`win32kbase.sys` `0xe8de0`, `user32.dll` `0x73ca0`),
/// delivering a guest `RIM_TYPEHID` `WM_INPUT` record to any matching
/// `RegisterRawInputDevices` target via `super::deliver_synthetic_hid_raw`.
pub unsafe extern "win64" fn NtUserInjectGenericHidInput(
    device: HANDLE,
    report: *const u8,
    report_size: u32,
) -> BOOL {
    if !misc::station::on_interactive_station() {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    if report_size == 0 {
        return fail_bool(e::INVALID_PARAMETER);
    }

    let id = device as usize;
    if id == 0 {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }

    let (usage_page, usage, expected_len, live_token) = {
        let table = generic_hid_devices()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(dev) = table.get(&id) else {
            return fail_bool(err::ERROR_INVALID_HANDLE);
        };
        (
            dev.usage_page,
            dev.usage,
            dev.input_report_len,
            Arc::downgrade(&dev.live),
        )
    };

    if groups::injection_blocked() {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }

    if report_size != u32::from(expected_len) {
        return fail_bool(e::INVALID_PARAMETER);
    }

    // Retail `RIMIDE_InjectGenericHidInput` (`0xe96bc..0xe9723`) probes `report`
    // for native 4-byte alignment and readable user memory under SEH, mapping any
    // fault to `STATUS_INVALID_PARAMETER` -> `ERROR_INVALID_PARAMETER` (`87`).
    if (report as usize) & 3 != 0 {
        return fail_bool(e::INVALID_PARAMETER);
    }
    let mut payload = vec![0u8; report_size as usize];
    if !read_guest_exact(report, &mut payload) {
        return fail_bool(e::INVALID_PARAMETER);
    }

    if live_token.upgrade().is_none() {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }
    if groups::injection_blocked() {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }

    super::deliver_synthetic_hid_raw(id, usage_page, usage, &payload);
    TRUE
}

/// Removes a guest-local generic HID injection device handle created by
/// `NtUserInitializeGenericHidInjection`. Called from
/// `user32::input::ext::remove_input_device` / `DestroySyntheticPointerDevice` /
/// `NtUserRemoveInjectionDevice`.
pub(crate) fn remove_input_device(device: usize) -> bool {
    if device == 0 {
        return false;
    }
    let Some(lock) = GENERIC_HID_DEVICES.get() else {
        return false;
    };
    lock.lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&device)
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::HWND;
    use crate::user32::{
        message, window, wm, MSG, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::ffi::c_void;
    use std::sync::mpsc;

    const RIDEV_REMOVE: u32 = 0x0000_0001;
    const RIDEV_INPUTSINK: u32 = 0x0000_0100;
    const RID_INPUT: u32 = 0x1000_0003;
    const RIM_TYPEHID: u32 = 2;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_GUARD: u32 = 0x100;

    // Vendor-defined page 0xFF00, usage 0x01, 4-byte input payload -> InputReportByteLength = 5.
    #[repr(align(4))]
    #[derive(Clone, Copy)]
    struct AlignedDesc<const N: usize>([u8; N]);

    const VENDOR_DESC_NO_RID: AlignedDesc<21> = AlignedDesc([
        0x06, 0x00, 0xFF, // Usage Page (Vendor 0xFF00)
        0x09, 0x01, // Usage (0x01)
        0xA1, 0x01, // Collection (Application)
        0x09, 0x20, //   Usage (0x20)
        0x15, 0x00, //   Logical Minimum (0)
        0x26, 0xFF, 0x00, //   Logical Maximum (255)
        0x75, 0x08, //   Report Size (8)
        0x95, 0x04, //   Report Count (4)
        0x81, 0x02, //   Input (Data, Var, Abs)
        0xC0, // End Collection
    ]);

    // Vendor-defined page 0xFF42, usage 0x07, Report ID 0x03, 3-byte payload -> InputReportByteLength = 4.
    const VENDOR_DESC_WITH_RID: AlignedDesc<23> = AlignedDesc([
        0x06, 0x42, 0xFF, // Usage Page (Vendor 0xFF42)
        0x09, 0x07, // Usage (0x07)
        0xA1, 0x01, // Collection (Application)
        0x85, 0x03, //   Report ID (3)
        0x09, 0x30, //   Usage (0x30)
        0x15, 0x00, //   Logical Minimum (0)
        0x26, 0xFF, 0x00, //   Logical Maximum (255)
        0x75, 0x08, //   Report Size (8)
        0x95, 0x03, //   Report Count (3)
        0x81, 0x02, //   Input (Data, Var, Abs)
        0xC0, // End Collection
    ]);

    // Digitizer Touch Screen (0x0D / 0x04) — must be rejected with ERROR_NOT_SUPPORTED.
    const DIGITIZER_DESC: AlignedDesc<19> = AlignedDesc([
        0x05, 0x0D, // Usage Page (Digitizers)
        0x09, 0x04, // Usage (Touch Screen)
        0xA1, 0x01, // Collection (Application)
        0x09, 0x42, //   Usage (Tip Switch)
        0x15, 0x00, //   Logical Minimum (0)
        0x25, 0x01, //   Logical Maximum (1)
        0x75, 0x01, //   Report Size (1)
        0x95, 0x08, //   Report Count (8)
        0x81, 0x02, //   Input (Data, Var, Abs)
        0xC0, // End Collection
    ]);

    // Generic Desktop Mouse (0x01 / 0x02) — must be rejected with ERROR_NOT_SUPPORTED.
    const MOUSE_DESC: AlignedDesc<19> = AlignedDesc([
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x02, // Usage (Mouse)
        0xA1, 0x01, // Collection (Application)
        0x09, 0x30, //   Usage (X)
        0x15, 0x81, //   Logical Minimum (-127)
        0x25, 0x7F, //   Logical Maximum (127)
        0x75, 0x08, //   Report Size (8)
        0x95, 0x02, //   Report Count (2)
        0x81, 0x06, //   Input (Data, Var, Rel)
        0xC0, // End Collection
    ]);

    // Vendor Output-only (no Input items) — must be rejected with ERROR_INVALID_PARAMETER.
    const VENDOR_OUTPUT_ONLY_DESC: AlignedDesc<21> = AlignedDesc([
        0x06, 0x00, 0xFF, // Usage Page (Vendor 0xFF00)
        0x09, 0x01, // Usage (0x01)
        0xA1, 0x01, // Collection (Application)
        0x09, 0x20, //   Usage (0x20)
        0x15, 0x00, //   Logical Minimum (0)
        0x26, 0xFF, 0x00, //   Logical Maximum (255)
        0x75, 0x08, //   Report Size (8)
        0x95, 0x04, //   Report Count (4)
        0x91, 0x02, //   Output (Data, Var, Abs)
        0xC0, // End Collection
    ]);

    #[repr(align(4))]
    struct AlignedInfo([u8; GENERIC_HID_INFO_SIZE]);

    fn make_info(desc: &[u8]) -> AlignedInfo {
        let mut info = AlignedInfo([0u8; GENERIC_HID_INFO_SIZE]);
        info.0[INFO_DESC_PTR_OFF..INFO_DESC_PTR_OFF + 8]
            .copy_from_slice(&(desc.as_ptr() as usize as u64).to_le_bytes());
        info.0[INFO_DESC_LEN_OFF..INFO_DESC_LEN_OFF + 2]
            .copy_from_slice(&(desc.len() as u16).to_le_bytes());
        info
    }

    fn virtual_window(name: &str) -> HWND {
        window::create_virtual_dialog_hwnd(name, "", 0, WNDPROC_HANDLE_DEF_WINDOW_W) as HWND
    }

    #[test]
    fn vendor_hid_delivery_handle_identity_block_input_and_teardown() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        assert!(!crate::macos::active());

        std::thread::spawn(|| unsafe {
            let hwnd = virtual_window("GenericHid309Listener");
            let other_hwnd = virtual_window("GenericHid309Other");
            assert!(!hwnd.is_null() && !other_hwnd.is_null());

            let rid_main = super::super::RAWINPUTDEVICE {
                usage_page: 0xFF00,
                usage: 0x01,
                flags: RIDEV_INPUTSINK,
                target: hwnd as usize,
            };
            let rid_other = super::super::RAWINPUTDEVICE {
                usage_page: 0xFF42,
                usage: 0x07,
                flags: RIDEV_INPUTSINK,
                target: other_hwnd as usize,
            };
            assert_eq!(
                super::super::RegisterRawInputDevices(&rid_main, 1, 16),
                TRUE
            );
            assert_eq!(
                super::super::RegisterRawInputDevices(&rid_other, 1, 16),
                TRUE
            );

            // Preserve caller LastError on success + unaligned out_device write.
            let info1 = make_info(&VENDOR_DESC_NO_RID.0);
            let mut out_buf = [0xAAu8; 16];
            crate::teb::set_last_error(0x3090_0001);
            assert_eq!(
                NtUserInitializeGenericHidInjection(
                    info1.0.as_ptr(),
                    out_buf.as_mut_ptr().add(1).cast::<HANDLE>(),
                ),
                TRUE
            );
            assert_eq!(crate::teb::last_error(), 0x3090_0001);
            assert_eq!(out_buf[0], 0xAA);
            assert_eq!(out_buf[9], 0xAA);
            let dev1 = u64::from_le_bytes(out_buf[1..9].try_into().unwrap()) as usize as HANDLE;
            assert!(!dev1.is_null());

            let info2 = make_info(&VENDOR_DESC_WITH_RID.0);
            let mut dev2: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeGenericHidInjection(info2.0.as_ptr(), &mut dev2),
                TRUE
            );
            assert!(!dev2.is_null() && dev2 != dev1);

            // Exact report length succeeds and delivers RIM_TYPEHID WM_INPUT with matching handle identity.
            #[repr(align(4))]
            struct Rep5([u8; 5]);
            let rep1 = Rep5([0x00, 0x11, 0x22, 0x33, 0x44]);
            crate::teb::set_last_error(0x3090_0002);
            assert_eq!(
                NtUserInjectGenericHidInput(dev1, rep1.0.as_ptr(), rep1.0.len() as u32),
                TRUE
            );
            assert_eq!(crate::teb::last_error(), 0x3090_0002);

            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE),
                TRUE
            );
            let mut cb = 0u32;
            assert_eq!(
                super::super::GetRawInputData(
                    msg.lparam as usize,
                    RID_INPUT,
                    null_mut(),
                    &mut cb,
                    24,
                ),
                0
            );
            assert_eq!(cb, 24 + 8 + 5);
            let mut raw = vec![0u8; cb as usize];
            assert_eq!(
                super::super::GetRawInputData(
                    msg.lparam as usize,
                    RID_INPUT,
                    raw.as_mut_ptr(),
                    &mut cb,
                    24,
                ),
                cb
            );
            assert_eq!(u32::from_le_bytes(raw[0..4].try_into().unwrap()), RIM_TYPEHID);
            assert_eq!(
                u64::from_le_bytes(raw[8..16].try_into().unwrap()),
                dev1 as usize as u64
            );
            assert_eq!(u32::from_le_bytes(raw[24..28].try_into().unwrap()), 5);
            assert_eq!(u32::from_le_bytes(raw[28..32].try_into().unwrap()), 1);
            assert_eq!(&raw[32..37], &rep1.0);

            // Unrelated listener did not receive dev1's report.
            let mut empty = MSG::default();
            assert_eq!(
                message::PeekMessageW(
                    &mut empty,
                    other_hwnd,
                    wm::INPUT,
                    wm::INPUT,
                    message::PM_REMOVE
                ),
                FALSE
            );

            // Second device (Report ID 0x03, len 4) delivers to its matching listener with dev2 identity.
            #[repr(align(4))]
            struct Rep4([u8; 4]);
            let rep2 = Rep4([0x03, 0xDE, 0xAD, 0xBE]);
            assert_eq!(
                NtUserInjectGenericHidInput(dev2, rep2.0.as_ptr(), rep2.0.len() as u32),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(
                    &mut msg,
                    other_hwnd,
                    wm::INPUT,
                    wm::INPUT,
                    message::PM_REMOVE
                ),
                TRUE
            );
            cb = 0;
            assert_eq!(
                super::super::GetRawInputData(
                    msg.lparam as usize,
                    RID_INPUT,
                    null_mut(),
                    &mut cb,
                    24,
                ),
                0
            );
            let mut raw2 = vec![0u8; cb as usize];
            assert_eq!(
                super::super::GetRawInputData(
                    msg.lparam as usize,
                    RID_INPUT,
                    raw2.as_mut_ptr(),
                    &mut cb,
                    24,
                ),
                cb
            );
            assert_eq!(
                u64::from_le_bytes(raw2[8..16].try_into().unwrap()),
                dev2 as usize as u64
            );
            assert_eq!(&raw2[32..36], &rep2.0);

            // BlockInput from another thread must block generic HID injection with ERROR_ACCESS_DENIED.
            let (tx_locked, rx_locked) = mpsc::channel();
            let (tx_release, rx_release) = mpsc::channel();
            let blocker = std::thread::spawn(move || {
                assert_eq!(groups::BlockInput(TRUE), TRUE);
                tx_locked.send(()).unwrap();
                let released = rx_release.recv_timeout(std::time::Duration::from_secs(10));
                assert_eq!(groups::BlockInput(FALSE), TRUE);
                released.unwrap();
            });
            rx_locked.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            assert_eq!(
                NtUserInjectGenericHidInput(dev1, rep1.0.as_ptr(), rep1.0.len() as u32),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                message::PeekMessageW(&mut empty, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE),
                FALSE
            );
            tx_release.send(()).unwrap();
            blocker.join().unwrap();

            // After unblock, injection succeeds again.
            assert_eq!(
                NtUserInjectGenericHidInput(dev1, rep1.0.as_ptr(), rep1.0.len() as u32),
                TRUE
            );
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE),
                TRUE
            );

            // Teardown via remove_input_device retires the handle; subsequent inject fails.
            assert!(remove_input_device(dev1 as usize));
            assert!(!remove_input_device(dev1 as usize));
            assert_eq!(
                NtUserInjectGenericHidInput(dev1, rep1.0.as_ptr(), rep1.0.len() as u32),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                message::PeekMessageW(&mut empty, hwnd, wm::INPUT, wm::INPUT, message::PM_REMOVE),
                FALSE
            );

            // Re-creating a device issues a strictly distinct handle.
            let mut dev3: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeGenericHidInjection(info1.0.as_ptr(), &mut dev3),
                TRUE
            );
            assert!(!dev3.is_null() && dev3 != dev1 && dev3 != dev2);
            assert!(remove_input_device(dev3 as usize));
            assert!(remove_input_device(dev2 as usize));

            let unreg1 = super::super::RAWINPUTDEVICE {
                usage_page: 0xFF00,
                usage: 0x01,
                flags: RIDEV_REMOVE,
                target: 0,
            };
            let unreg2 = super::super::RAWINPUTDEVICE {
                usage_page: 0xFF42,
                usage: 0x07,
                flags: RIDEV_REMOVE,
                target: 0,
            };
            assert_eq!(super::super::RegisterRawInputDevices(&unreg1, 1, 16), TRUE);
            assert_eq!(super::super::RegisterRawInputDevices(&unreg2, 1, 16), TRUE);
            assert_eq!(window::DestroyWindow(other_hwnd), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn negative_validation_guest_memory_fields_descriptors_and_capacity() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        assert!(!crate::macos::active());

        unsafe {
            let mut out: HANDLE = null_mut();
            let valid_info = make_info(&VENDOR_DESC_NO_RID.0);

            // 1. Null / misaligned info pointer -> ERROR_NOACCESS.
            assert_eq!(
                NtUserInitializeGenericHidInjection(std::ptr::null(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            let mut unaligned_info = [0u8; GENERIC_HID_INFO_SIZE + 4];
            unaligned_info[1..1 + GENERIC_HID_INFO_SIZE].copy_from_slice(&valid_info.0);
            assert_eq!(
                NtUserInitializeGenericHidInjection(unaligned_info.as_ptr().add(1), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOACCESS);

            // 2. Nonzero unverified / unsupported fields in 0x40-byte info -> ERROR_NOT_SUPPORTED.
            for &bad_off in &[0x00usize, 0x08, 0x10, 0x18, 0x2a, 0x30, 0x38, 0x3f] {
                let mut bad = make_info(&VENDOR_DESC_NO_RID.0);
                bad.0[bad_off] = 1;
                assert_eq!(
                    NtUserInitializeGenericHidInjection(bad.0.as_ptr(), &mut out),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
            }

            // 3. Descriptor pointer / length edge cases.
            let zero_info = AlignedInfo([0u8; GENERIC_HID_INFO_SIZE]);
            assert_eq!(
                NtUserInitializeGenericHidInjection(zero_info.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let mut zero_len = make_info(&VENDOR_DESC_NO_RID.0);
            zero_len.0[INFO_DESC_LEN_OFF..INFO_DESC_LEN_OFF + 2].copy_from_slice(&0u16.to_le_bytes());
            assert_eq!(
                NtUserInitializeGenericHidInjection(zero_len.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let mut null_ptr_nonzero_len = AlignedInfo([0u8; GENERIC_HID_INFO_SIZE]);
            null_ptr_nonzero_len.0[INFO_DESC_LEN_OFF..INFO_DESC_LEN_OFF + 2]
                .copy_from_slice(&(VENDOR_DESC_NO_RID.0.len() as u16).to_le_bytes());
            assert_eq!(
                NtUserInitializeGenericHidInjection(null_ptr_nonzero_len.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOACCESS);

            let mut unaligned_desc = [0u8; 28];
            unaligned_desc[1..1 + VENDOR_DESC_NO_RID.0.len()]
                .copy_from_slice(&VENDOR_DESC_NO_RID.0);
            let mut bad_desc_align = AlignedInfo([0u8; GENERIC_HID_INFO_SIZE]);
            bad_desc_align.0[INFO_DESC_PTR_OFF..INFO_DESC_PTR_OFF + 8]
                .copy_from_slice(&(unaligned_desc.as_ptr().add(1) as usize as u64).to_le_bytes());
            bad_desc_align.0[INFO_DESC_LEN_OFF..INFO_DESC_LEN_OFF + 2]
                .copy_from_slice(&(VENDOR_DESC_NO_RID.0.len() as u16).to_le_bytes());
            assert_eq!(
                NtUserInitializeGenericHidInjection(bad_desc_align.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOACCESS);

            // 4. Non-vendor (Digitizer / Mouse) and multi-TLC descriptors -> ERROR_NOT_SUPPORTED.
            for desc in [&DIGITIZER_DESC.0[..], &MOUSE_DESC.0[..]] {
                let info = make_info(desc);
                assert_eq!(
                    NtUserInitializeGenericHidInjection(info.0.as_ptr(), &mut out),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
            }
            let mut multi_tlc = AlignedDesc([0u8; 44]);
            multi_tlc.0[0..21].copy_from_slice(&VENDOR_DESC_NO_RID.0);
            multi_tlc.0[21..42].copy_from_slice(&VENDOR_DESC_NO_RID.0);
            let info_multi = make_info(&multi_tlc.0[..42]);
            assert_eq!(
                NtUserInitializeGenericHidInjection(info_multi.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);

            // 5. Output-only and malformed descriptors -> ERROR_INVALID_PARAMETER.
            let info_out_only = make_info(&VENDOR_OUTPUT_ONLY_DESC.0);
            assert_eq!(
                NtUserInitializeGenericHidInjection(info_out_only.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Truncated, unclosed collection, non-Application TLC.
            let truncated = AlignedDesc([0x06u8, 0x00, 0x00, 0x00]);
            let info_trunc = make_info(&truncated.0[..2]);
            assert_eq!(
                NtUserInitializeGenericHidInjection(info_trunc.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let info_unclosed = make_info(&VENDOR_DESC_NO_RID.0[..VENDOR_DESC_NO_RID.0.len() - 1]);
            assert_eq!(
                NtUserInitializeGenericHidInjection(info_unclosed.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            let mut phys_tlc = VENDOR_DESC_NO_RID;
            phys_tlc.0[6] = 0x00; // Physical collection instead of Application
            let info_phys = make_info(&phys_tlc.0);
            assert_eq!(
                NtUserInitializeGenericHidInjection(info_phys.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // 6. Null / PAGE_READONLY / PAGE_NOACCESS / PAGE_GUARD memory checks.
            assert_eq!(
                NtUserInitializeGenericHidInjection(valid_info.0.as_ptr(), null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOACCESS);

            let pair = memory::VirtualAlloc(
                null_mut(),
                0x8000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(pair.cast::<c_void>(), 0x4000, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(
                memory::VirtualProtect(
                    pair.add(0x4000).cast::<c_void>(),
                    0x4000,
                    PAGE_READWRITE | PAGE_GUARD,
                    &mut old_prot
                ),
                TRUE
            );
            // Unwritable out_device on PAGE_READONLY -> ERROR_NOACCESS (no handle leak).
            assert_eq!(
                NtUserInitializeGenericHidInjection(valid_info.0.as_ptr(), pair.cast::<HANDLE>()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            // Straddling PAGE_GUARD -> ERROR_NOACCESS.
            assert_eq!(
                NtUserInitializeGenericHidInjection(
                    pair.add(0x4000 - 0x20),
                    &mut out
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            // Descriptor pointer straddling PAGE_GUARD -> ERROR_NOACCESS.
            let mut guard_desc_info = AlignedInfo([0u8; GENERIC_HID_INFO_SIZE]);
            guard_desc_info.0[INFO_DESC_PTR_OFF..INFO_DESC_PTR_OFF + 8]
                .copy_from_slice(&(pair.add(0x4000 - 8) as usize as u64).to_le_bytes());
            guard_desc_info.0[INFO_DESC_LEN_OFF..INFO_DESC_LEN_OFF + 2]
                .copy_from_slice(&(VENDOR_DESC_NO_RID.0.len() as u16).to_le_bytes());
            assert_eq!(
                NtUserInitializeGenericHidInjection(guard_desc_info.0.as_ptr(), &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::NOACCESS);

            // 7. NtUserInjectGenericHidInput negative validation.
            let mut dev: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeGenericHidInjection(valid_info.0.as_ptr(), &mut dev),
                TRUE
            );
            #[repr(align(4))]
            struct RepBuf([u8; 8]);
            let rep = RepBuf([0; 8]);

            assert_eq!(NtUserInjectGenericHidInput(dev, rep.0.as_ptr(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            assert_eq!(NtUserInjectGenericHidInput(null_mut(), rep.0.as_ptr(), 5), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            assert_eq!(
                NtUserInjectGenericHidInput(0x5cff_fffcusize as HANDLE, rep.0.as_ptr(), 5),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Wrong report sizes (short & long).
            assert_eq!(NtUserInjectGenericHidInput(dev, rep.0.as_ptr(), 4), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(NtUserInjectGenericHidInput(dev, rep.0.as_ptr(), 6), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            // Null, misaligned, PAGE_NOACCESS, and PAGE_GUARD report pointers -> ERROR_INVALID_PARAMETER.
            assert_eq!(NtUserInjectGenericHidInput(dev, std::ptr::null(), 5), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            assert_eq!(NtUserInjectGenericHidInput(dev, rep.0.as_ptr().add(1), 5), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            assert_eq!(NtUserInjectGenericHidInput(dev, pair.add(0x4000 - 4), 5), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            assert_eq!(
                memory::VirtualProtect(pair.cast::<c_void>(), 0x4000, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            assert_eq!(NtUserInjectGenericHidInput(dev, pair, 5), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

            assert_eq!(memory::VirtualFree(pair.cast::<c_void>(), 0, MEM_RELEASE), TRUE);
            assert!(remove_input_device(dev as usize));

            // 8. Capacity bound (64 devices -> 65th fails with ERROR_NOT_ENOUGH_MEMORY).
            let mut handles = Vec::new();
            for _ in 0..MAX_GENERIC_HID_DEVICES {
                let mut h: HANDLE = null_mut();
                assert_eq!(
                    NtUserInitializeGenericHidInjection(valid_info.0.as_ptr(), &mut h),
                    TRUE
                );
                handles.push(h);
            }
            let mut extra: HANDLE = null_mut();
            assert_eq!(
                NtUserInitializeGenericHidInjection(valid_info.0.as_ptr(), &mut extra),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert!(extra.is_null());

            let first = handles.remove(0);
            assert!(remove_input_device(first as usize));
            assert_eq!(
                NtUserInitializeGenericHidInjection(valid_info.0.as_ptr(), &mut extra),
                TRUE
            );
            assert!(!extra.is_null() && extra != first);
            assert!(remove_input_device(extra as usize));
            for h in handles {
                assert!(remove_input_device(h as usize));
            }
        }
    }
}
