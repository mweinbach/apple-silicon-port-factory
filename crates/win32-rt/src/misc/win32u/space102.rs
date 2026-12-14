//! Guest-local input-space configuration, cursor/pointer-device input-space
//! routing, OneCore transform mode, and uniform-space DPI mapping syscalls for
//! `win32u.dll` (`win32u::space102`).
//!
//! # Implemented exports (8 `win32u.dll` syscalls)
//! - `NtConfigureInputSpace(input_space: *const u8, regions: *const u8, region_count: u32) -> BOOL`
//! - `NtInputSpaceRegionFromPoint(space_id: u64, pt: u64, out_region: *mut u8) -> BOOL`
//! - `NtSetCursorInputSpace(space_id: u64) -> BOOL`
//! - `NtSetPointerDeviceInputSpace(device: HANDLE, space_id: *const u64, bounds: *const RECT) -> BOOL`
//! - `NtUserGetPointerDeviceInputSpace(device: HANDLE, out_luid: *mut u64) -> BOOL`
//! - `NtEnableOneCoreTransformMode() -> BOOL`
//! - `NtIsOneCoreTransformMode() -> BOOL`
//! - `NtUserGetUniformSpaceMapping(hmonitor: HANDLE, out_rect: *mut RECT) -> BOOL`
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + public PDB inspection)
//! - Retail x64 `win32kbase.sys` (`10.0.26100.863`, `ImageBase 0x1c0000000`,
//!   SHA-256 `b5bdd12c6a07f6340029d267be6ef5ffca16c7f24e15cb50e557e96906d89227`,
//!   public `win32kbase.pdb` GUID `6D76500C9E5AA59812CC93815DB95EA21`):
//!   - `NtConfigureInputSpace` (`0x1d0c10`, SEH scope `0x1d0cef..0x1d0d8d`
//!     filter `0x25541c` -> `SetLastNtError` `0x1024c4`, `CInputConfig::Validate`
//!     `0x207984`, `zzzConfigureInputSpace` `0x208924`, `_ConfigureInputSpace`
//!     `0x207af8`, `_ProcessInputSpace` `0x20839c`, `_EnsureInputSpace`
//!     `0x207fb4`, `_FindDefaultInputSpace` `0x208008`,
//!     `_CreateLegacyInputSpace` `0x207cc0`):
//!     - 3 args `(const INPUT_SPACE *, const INPUT_SPACE_REGION *, ULONG)`.
//!     - `INPUT_SPACE` is `0x0c` bytes (`LUID id` at `+0x00`, `ULONG flags` at
//!       `+0x08`, unaligned read allowed). Rejects `LEGACY_SPACE_LUID`
//!       (`{LowPart: 0, HighPart: -2}` at `0x282450`) and `flags != 0` with
//!       `ERROR_INVALID_PARAMETER` (`87`).
//!     - `INPUT_SPACE_REGION` is `0xc8` bytes (`RECT output_rect` at `+0x00`,
//!       `ULONG flags` at `+0x10`, `u16 dpi` at `+0x14`, `u16 raw_dpi` at
//!       `+0x16`, display path fields at `+0x18..+0xa4`, `ULONG orientation` at
//!       `+0xa4`, `RECT mode_rect` at `+0xa8`, `RECT content_rect` at `+0xb8`).
//!     - When `region_count != 0`: rejects `(region_count as u64) * 0xc8 > u32::MAX`
//!       with `ERROR_INVALID_PARAMETER`, enforces 4-byte alignment on `regions`
//!       (`ExRaiseDatatypeMisalignment` -> `ERROR_NOACCESS` `998`), copies
//!       `region_count * 0xc8` bytes under SEH (`ERROR_NOACCESS` on fault).
//!     - Region validation (`0x207984`): exactly one of bit 1 (`0x2`, display)
//!       or bit 2 (`0x4`, virtual/non-display) must be set; display regions
//!       require `width > 0 && height > 0`, `orientation` in `1..=4`,
//!       `mode_rect` `{0, 0, w > 0, h > 0}`, and `content_rect` non-empty
//!       inside `mode_rect`; non-display regions require `width >= 0 &&
//!       height >= 0 && (width > 0 || height > 0)`; all regions require
//!       `dpi == 0 || dpi >= 96`.
//!     - Processing (`0x20839c`): normalizes `dpi < 96` to `raw_dpi.max(96)`
//!       and `raw_dpi == 0` to `dpi`; marks primary region with bit 0 (`0x1`)
//!       (last region with bit 0 set, else last region containing `(0, 0)`,
//!       else first region).
//!     - Passing `region_count == 0` removes an existing space with matching
//!       `id`; removing all custom spaces restores the legacy input space
//!       (`LEGACY_SPACE_LUID`). Updates default space, active mouse space, and
//!       pointer device overrides whose target space was removed.
//!   - `NtInputSpaceRegionFromPoint` (`0x1d0f70`, SEH scope `0x1d0fe5..0x1d1081`
//!     filter `0x25544e` -> `SetLastNtError`, `InputConfig::GetInputSpace`
//!     `0x207624`, `InputConfig::RegionFromPoint` `0x11e890` with strategy `0`):
//!     - 3 args `(LUID space_id /* rcx by value */, POINT pt /* rdx by value */,
//!       INPUT_SPACE_REGION *out_region /* r8 */)`.
//!     - Returns `FALSE` with `ERROR_INVALID_PARAMETER` without probing
//!       `out_region` when `space_id` is unknown or no region contains `pt`
//!       under half-open `[left, right) x [top, bottom)`.
//!     - On hit copies `0xc8` bytes via `RtlpCopyDeviceMemory` (unaligned
//!       allowed; write fault -> `ERROR_NOACCESS`), preserving `LastError`.
//!   - `NtSetCursorInputSpace` (`0x1d2370`, `CInputConfig::BindMouse`
//!     `0x207230`, `CMouseConfig::FindInputSpace` `0x172400`,
//!     `InputConfig::Mouse::GetInputSpaceId` `0x126ddc`):
//!     - 1 arg `(LUID space_id /* rcx by value */)`. Stores the requested
//!       cursor space LUID (`0` = `DEFAULT_MOUSE_LUID` at `0x27e050` selects
//!       the default space; unknown non-zero LUID falls back to the default
//!       space until a matching space is configured), returning `TRUE` and
//!       preserving `LastError`.
//!   - `NtSetPointerDeviceInputSpace` (`0x1d2480`, SEH scope
//!     `0x1d2542..0x1d259a` filter `0x2555d8` -> `SetLastNtError`,
//!     `RIMSetPointerDeviceInputSpace` `0x1f5928`, `RIMSetDeviceOutputConfig`
//!     `0x73858`, `rimSetPointerDeviceOutputConfig` `0x73558`):
//!     - 3 args `(HANDLE device, const LUID *space_id, const RECT *bounds)`.
//!     - Resolves `device` as a live non-touchpad pointer device first
//!       (`ERROR_INVALID_PARAMETER` on invalid/non-pointer handle without
//!       probing `space_id` or `bounds`).
//!     - Reads optional 8-byte `space_id` and optional 16-byte `bounds`
//!       (unaligned allowed; fault -> `ERROR_NOACCESS`).
//!     - `space_id == NULL` clears any explicit override so the device reverts
//!       to the default input space. Non-NULL `space_id` must match an active
//!       input space (`ERROR_INVALID_PARAMETER` otherwise, preserving prior
//!       binding).
//!   - `NtUserGetPointerDeviceInputSpace` (`0x1d40f0`, SEH scope
//!     `0x1d415d..0x1d4182` filter `0x255510` -> `SetLastNtError`,
//!     `ResolveMouseOrPointerDevice` `0xa1a10`):
//!     - 2 args `(HANDLE device, LUID *out_luid)`.
//!     - Accepts `INVALID_HANDLE_VALUE` (`-1`) or a mouse raw-input handle
//!       (returns active cursor/mouse input space LUID) or a live pointer
//!       device handle (returns the device's effective input space LUID);
//!       invalid handles fail with `ERROR_INVALID_HANDLE` (`6`) without
//!       probing `out_luid`.
//!     - Writes 8-byte `LUID` via `RtlpCopyDeviceMemory` (unaligned allowed;
//!       write fault -> `ERROR_NOACCESS`), preserving `LastError`.
//!   - `NtEnableOneCoreTransformMode` (`0x1d0f30`) and
//!     `NtIsOneCoreTransformMode` (`0x148210`):
//!     - 0 args each; set/query process-wide bit `0x17` (`W32PROCESS+0x328`),
//!       returning `BOOL` and preserving `LastError`.
//!   - `NtUserGetUniformSpaceMapping` (`0xdc100`, SEH scope `0xdc182..0xdc1ab`
//!     filter `0x2549c8` -> `SetLastNtError`, `HMValidateSharedHandle`
//!     `0x30d30`, `DrvGetUniformSpaceMapping` `0xdbd9c`,
//!     `DrvIsUniformSpaceMapping` `0xdbfb0`, `CalculateUniformSpaceMapping`
//!     `0x14b9a4`, `bUniformSpaceDpiMode` `0x14bb70`,
//!     `MapMonitorToUnifromSpaceInStripe` `0x1de0c8`):
//!     - 2 args `(HMONITOR hmonitor, RECT *out_rect)`.
//!     - Validates `hmonitor` (`ERROR_INVALID_MONITOR_HANDLE = 0x5b5` on
//!       invalid handle without probing `out_rect`), checks guest registry
//!       `HKLM\Software\Microsoft\Windows\DWM\UniformSpaceDpiMode` (`REG_DWORD
//!       != 0`), verifies horizontal stripe contiguity of guest monitors,
//!       computes `96 / dpi` scaled rects rounded via `+ 0.5f` truncation from
//!       the `(0, 0)` origin monitor, and writes 16-byte `RECT` (unaligned
//!       allowed; write fault -> `ERROR_NOACCESS`).
//! - Retail x64 `win32u.dll` (`10.0.26100.863`, SHA-256
//!   `e3d7c79abd850ea500ef1b34a27727781c95ac33fc2a5f858b9a9c38017064cd`):
//!   confirms syscall stubs `0x3470` (`0x1110`), `0x78b0` (`0x1332`), `0x84f0`
//!   (`0x1394`), `0x8510` (`0x1395`), `0x9d10` (`0x1455`), `0x3f90` (`0x1169`),
//!   `0x78d0` (`0x1333`), `0xa170` (`0x1478`).
//! - Retail x64 `user32.dll` (`10.0.26100.712`, SHA-256
//!   `f307705f9a1582ddf531c7d1bbbca1cc75047c9c2c8d3532b7236d7eff3106ad`):
//!   confirms tail-jumps for ordinals `#2638` (`0x733e0` ->
//!   `NtConfigureInputSpace`), `#2639` (`0x74380` -> `NtSetCursorInputSpace`),
//!   and `#2652` (`0x73b30` -> `NtUserGetUniformSpaceMapping`), plus named
//!   tail-jumps `#1743`, `#1913`, `#2047`, `#2080`, `#2353`.
//!
//! # Intentionally omitted related syscalls
//! - `NtUserGetExtendedPointerDeviceProperty` (`win32kbase.sys` `0x1d37c0`,
//!   `ValidateProperty` `0x1fc524`): only succeeds for
//!   `POINTER_DEVICE_TYPE_TOUCH_PAD` (`7`); guest `touch73` rejects
//!   `PT_TOUCHPAD` creation (`ERROR_NOT_SUPPORTED`), so no live guest positive
//!   path exists.
//! - `NtUserSetDesktopColorTransform` (`win32kfull.sys` `0x2a5940`): dispatches
//!   a 5x5 color matrix asynchronously to external `dwm.exe` via
//!   `DwmAsyncSetDesktopColorTransform` (`0x314810`) with no getter syscall or
//!   observable guest consumer.
//! - `NtMITMinuserSetInputTransformOffset` (`win32u.dll` `0x7a70`) and
//!   `NtMinGetInputTransform` (`win32u.dll` `0x7cf0`): absent from retail
//!   `win32kbase.sys` (`17763`, `26100.863`) and `win32kfull.sys` (`26100.863`)
//!   exports and public PDBs; no corroborated Win64 ABI.
//! - `NtUpdateInputSinkTransforms`, `NtUserSetDesktopVisualInputSink`,
//!   `NtUserUpdateWindowInputSinkHints`, `NtUserGetDesktopVisualTransform`:
//!   sink/visual domain outside this module (`NtUserGetDesktopVisualTransform`
//!   also absent from retail `win32kbase.sys`/`win32kfull.sys`).
//!
//! # Documented limits
//! - Strictly single-process, guest-local state: there is no external `dwm.exe`
//!   or `shellExperienceComposer` token, so `NtSetCursorInputSpace` accepts
//!   guest-local calls directly without requiring a separate DWM session token.
//! - Pointer device handles resolve against live guest synthetic pointer
//!   devices (`user32::input::GetPointerDevices`) and the guest mouse raw-input
//!   handle (`INVALID_HANDLE_VALUE` or `FAKE_MOUSE_DEVICE`); host HID/display
//!   settings are never modified.

use crate::advapi32;
use crate::kernel32::memory;
use crate::macos::display;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, TRUE};
use crate::user32::input::{self, RawInputDeviceKind};
use crate::user32::{monitor, RECT};
use std::collections::HashMap;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

const INPUT_SPACE_SIZE: usize = 0x0c;
const INPUT_SPACE_REGION_SIZE: usize = 0xc8;
const RECT_SIZE: usize = 0x10;
const LUID_SIZE: usize = 0x08;

/// Sentinel LUID of the system-synthesized legacy input space (`win32kbase.sys`
/// `0x282450`: `{ LowPart: 0, HighPart: -2 }`).
const LEGACY_SPACE_LUID: u64 = 0xffff_fffe_0000_0000;
/// Sentinel LUID selecting the default input space for cursor binding
/// (`win32kbase.sys` `0x27e050`: `{ LowPart: 0, HighPart: 0 }`).
const DEFAULT_MOUSE_LUID: u64 = 0;

const INPUT_SPACE_FLAG_DEFAULT: u32 = 0x1;

const REGION_FLAG_PRIMARY: u32 = 0x1;
const REGION_FLAG_DISPLAY: u32 = 0x2;
const REGION_FLAG_NON_DISPLAY: u32 = 0x4;

const DEFAULT_DPI: u16 = 96;
const ERROR_INVALID_MONITOR_HANDLE: u32 = 0x5b5;

const DWM_REG_SUBKEY: &str = "Software\\Microsoft\\Windows\\DWM";
const UNIFORM_SPACE_DPI_VALUE: &str = "UniformSpaceDpiMode";

#[repr(C)]
#[derive(Clone, Copy)]
struct PointerDeviceInfo {
    _head: [u8; 8],
    handle: usize,
    _tail: [u8; 1064],
}

const _: () = {
    assert!(size_of::<PointerDeviceInfo>() == 1080);
    assert!(offset_of!(PointerDeviceInfo, handle) == 8);
    assert!(size_of::<RECT>() == RECT_SIZE);
};

#[derive(Clone)]
struct StoredRegion {
    raw: [u8; INPUT_SPACE_REGION_SIZE],
}

impl StoredRegion {
    fn rect(&self) -> RECT {
        RECT {
            left: read_i32_le(&self.raw, 0x00),
            top: read_i32_le(&self.raw, 0x04),
            right: read_i32_le(&self.raw, 0x08),
            bottom: read_i32_le(&self.raw, 0x0c),
        }
    }

    fn flags(&self) -> u32 {
        read_u32_le(&self.raw, 0x10)
    }

    fn set_flags(&mut self, flags: u32) {
        self.raw[0x10..0x14].copy_from_slice(&flags.to_le_bytes());
    }

    fn contains_point(&self, x: i32, y: i32) -> bool {
        let r = self.rect();
        x >= r.left && x < r.right && y >= r.top && y < r.bottom
    }
}

#[derive(Clone)]
struct StoredInputSpace {
    id: u64,
    flags: u32,
    is_legacy: bool,
    regions: Vec<StoredRegion>,
}

#[derive(Clone, Copy)]
struct PointerDeviceOverride {
    space_id: u64,
    _bounds: Option<RECT>,
}

struct InputSpaceState {
    initialized: bool,
    is_legacy_only: bool,
    spaces: Vec<StoredInputSpace>,
    mouse_requested_id: u64,
    mouse_active_id: u64,
    device_overrides: HashMap<usize, PointerDeviceOverride>,
}

impl Default for InputSpaceState {
    fn default() -> Self {
        Self {
            initialized: false,
            is_legacy_only: false,
            spaces: Vec::new(),
            mouse_requested_id: DEFAULT_MOUSE_LUID,
            mouse_active_id: LEGACY_SPACE_LUID,
            device_overrides: HashMap::new(),
        }
    }
}

static INPUT_SPACE_STATE: LazyLock<Mutex<InputSpaceState>> =
    LazyLock::new(|| Mutex::new(InputSpaceState::default()));

static ONE_CORE_TRANSFORM_MODE: AtomicBool = AtomicBool::new(false);

#[inline]
fn fail(code: u32) -> BOOL {
    teb::set_last_error(code);
    FALSE
}

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn read_i32_le(buf: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn read_u64_le(buf: &[u8], off: usize) -> u64 {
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

#[inline]
fn write_rect_le(buf: &mut [u8], off: usize, r: RECT) {
    buf[off..off + 4].copy_from_slice(&r.left.to_le_bytes());
    buf[off + 4..off + 8].copy_from_slice(&r.top.to_le_bytes());
    buf[off + 8..off + 12].copy_from_slice(&r.right.to_le_bytes());
    buf[off + 12..off + 16].copy_from_slice(&r.bottom.to_le_bytes());
}

#[inline]
fn decode_rect_le(buf: &[u8]) -> RECT {
    RECT {
        left: read_i32_le(buf, 0x00),
        top: read_i32_le(buf, 0x04),
        right: read_i32_le(buf, 0x08),
        bottom: read_i32_le(buf, 0x0c),
    }
}

/// Validates an `INPUT_SPACE` header (`0x0c` bytes) and `region_count`
/// `INPUT_SPACE_REGION` descriptors (`0xc8` bytes each), matching
/// `win32kbase!CInputConfig::Validate` (`0x207984`).
fn validate_input_space(space_id: u64, space_flags: u32, raw_regions: &[u8]) -> bool {
    if space_id == LEGACY_SPACE_LUID || space_flags != 0 {
        return false;
    }
    debug_assert_eq!(raw_regions.len() % INPUT_SPACE_REGION_SIZE, 0);
    for chunk in raw_regions.chunks_exact(INPUT_SPACE_REGION_SIZE) {
        let flags = read_u32_le(chunk, 0x10);
        let has_display = (flags & REGION_FLAG_DISPLAY) != 0;
        let has_non_display = (flags & REGION_FLAG_NON_DISPLAY) != 0;
        if has_display == has_non_display {
            return false;
        }
        let left = read_i32_le(chunk, 0x00);
        let top = read_i32_le(chunk, 0x04);
        let right = read_i32_le(chunk, 0x08);
        let bottom = read_i32_le(chunk, 0x0c);
        let width = right.wrapping_sub(left);
        let height = bottom.wrapping_sub(top);
        if has_non_display {
            if width < 0 || height < 0 || (width == 0 && height == 0) {
                return false;
            }
        } else if width <= 0 || height <= 0 {
            return false;
        }

        let dpi = read_u16_le(chunk, 0x14);
        // Rejects 1..=95 (`sub ax, 1; cmp ax, 0x5e; jbe fail`); allows 0 or >= 96.
        if dpi.wrapping_sub(1) <= 0x5e {
            return false;
        }

        if has_display {
            let orientation = read_u32_le(chunk, 0xa4);
            if orientation.wrapping_sub(1) > 3 {
                return false;
            }
            let m_left = read_i32_le(chunk, 0xa8);
            let m_top = read_i32_le(chunk, 0xac);
            let m_right = read_i32_le(chunk, 0xb0);
            let m_bottom = read_i32_le(chunk, 0xb4);
            if m_left != 0
                || m_top != 0
                || m_right.wrapping_sub(m_left) <= 0
                || m_bottom.wrapping_sub(m_top) <= 0
            {
                return false;
            }
            let c_left = read_i32_le(chunk, 0xb8);
            let c_top = read_i32_le(chunk, 0xbc);
            let c_right = read_i32_le(chunk, 0xc0);
            let c_bottom = read_i32_le(chunk, 0xc4);
            if c_left < 0
                || c_top < 0
                || c_right.wrapping_sub(c_left) <= 0
                || c_bottom.wrapping_sub(c_top) <= 0
                || c_right > m_right
                || c_bottom > m_bottom
            {
                return false;
            }
        }
    }
    true
}

/// Normalizes region DPIs and primary-region bit 0 (`0x1`), matching
/// `win32kbase!CInputConfig::_ProcessInputSpace` (`0x20839c`).
fn process_regions(regions: &mut [StoredRegion]) {
    let mut explicit_primary: Option<usize> = None;
    let mut fallback_primary: Option<usize> = None;

    for (idx, reg) in regions.iter_mut().enumerate() {
        let flags = reg.flags();
        if (flags & REGION_FLAG_PRIMARY) != 0 {
            explicit_primary = Some(idx);
        }
        if fallback_primary.is_none() || reg.contains_point(0, 0) {
            fallback_primary = Some(idx);
        }

        let mut dpi = read_u16_le(&reg.raw, 0x14);
        let raw_dpi = read_u16_le(&reg.raw, 0x16);
        if dpi < DEFAULT_DPI {
            dpi = raw_dpi.max(DEFAULT_DPI);
            reg.raw[0x14..0x16].copy_from_slice(&dpi.to_le_bytes());
        }
        if raw_dpi == 0 {
            reg.raw[0x16..0x18].copy_from_slice(&dpi.to_le_bytes());
        }
    }

    if let Some(primary_idx) = explicit_primary.or(fallback_primary) {
        let flags = regions[primary_idx].flags() | REGION_FLAG_PRIMARY;
        regions[primary_idx].set_flags(flags);
    }
}

/// Builds the fallback legacy input space (`LEGACY_SPACE_LUID`) from live
/// guest monitors, matching `win32kbase!CInputConfig::_CreateLegacyInputSpace`
/// (`0x207cc0`).
fn build_legacy_input_space() -> StoredInputSpace {
    let adapter_luid = monitor::ccd_adapter_luid();
    let mons = display::monitors();
    let mut regions = Vec::with_capacity(mons.len().max(1));

    if mons.is_empty() {
        let mut raw = [0u8; INPUT_SPACE_REGION_SIZE];
        let rect = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        write_rect_le(&mut raw, 0x00, rect);
        raw[0x10..0x14].copy_from_slice(&(REGION_FLAG_PRIMARY | REGION_FLAG_DISPLAY).to_le_bytes());
        raw[0x14..0x16].copy_from_slice(&DEFAULT_DPI.to_le_bytes());
        raw[0x16..0x18].copy_from_slice(&DEFAULT_DPI.to_le_bytes());
        raw[0x18..0x20].copy_from_slice(&adapter_luid.to_le_bytes());
        raw[0x24..0x2c].copy_from_slice(&adapter_luid.to_le_bytes());
        raw[0xa4..0xa8].copy_from_slice(&1u32.to_le_bytes());
        write_rect_le(&mut raw, 0xa8, rect);
        write_rect_le(&mut raw, 0xb8, rect);
        regions.push(StoredRegion { raw });
    } else {
        for (idx, m) in mons.iter().enumerate() {
            let hmon = monitor::hmonitor_for_id(m.id);
            let rect = if hmon != 0 {
                monitor::monitor_bounds(hmon).unwrap_or(m.rect)
            } else {
                m.rect
            };
            let w = rect.right.saturating_sub(rect.left).max(1);
            let h = rect.bottom.saturating_sub(rect.top).max(1);
            let dpi = (if hmon != 0 {
                monitor::dpi_for_monitor(hmon).unwrap_or_else(|| m.dpi())
            } else {
                m.dpi()
            })
            .clamp(DEFAULT_DPI as u32, u16::MAX as u32) as u16;

            let mut raw = [0u8; INPUT_SPACE_REGION_SIZE];
            write_rect_le(&mut raw, 0x00, rect);
            let flags = REGION_FLAG_DISPLAY | if m.primary { REGION_FLAG_PRIMARY } else { 0 };
            raw[0x10..0x14].copy_from_slice(&flags.to_le_bytes());
            raw[0x14..0x16].copy_from_slice(&dpi.to_le_bytes());
            raw[0x16..0x18].copy_from_slice(&dpi.to_le_bytes());
            raw[0x18..0x20].copy_from_slice(&adapter_luid.to_le_bytes());
            raw[0x20..0x24].copy_from_slice(&(idx as u32).to_le_bytes());
            raw[0x24..0x2c].copy_from_slice(&adapter_luid.to_le_bytes());
            raw[0x2c..0x30].copy_from_slice(&(idx as u32).to_le_bytes());
            raw[0xa4..0xa8].copy_from_slice(&1u32.to_le_bytes());
            let mode_rect = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            write_rect_le(&mut raw, 0xa8, mode_rect);
            write_rect_le(&mut raw, 0xb8, mode_rect);
            regions.push(StoredRegion { raw });
        }
    }

    process_regions(&mut regions);
    StoredInputSpace {
        id: LEGACY_SPACE_LUID,
        flags: INPUT_SPACE_FLAG_DEFAULT,
        is_legacy: true,
        regions,
    }
}

impl InputSpaceState {
    fn ensure_initialized(&mut self) {
        if !self.initialized {
            self.initialized = true;
            self.ensure_input_space();
            self.find_default_input_space();
            self.find_mouse_input_space();
        }
    }

    /// Matches `CInputConfig::_EnsureInputSpace` (`0x207fb4`).
    fn ensure_input_space(&mut self) {
        if self.spaces.is_empty() {
            self.is_legacy_only = true;
            self.spaces.push(build_legacy_input_space());
        }
    }

    /// Matches `CInputConfig::_FindDefaultInputSpace` (`0x208008`).
    fn find_default_input_space(&mut self) {
        let mut legacy_idx: Option<usize> = None;
        let mut prev_default_idx: Option<usize> = None;
        for (idx, sp) in self.spaces.iter_mut().enumerate() {
            if sp.is_legacy {
                legacy_idx = Some(idx);
            }
            if (sp.flags & INPUT_SPACE_FLAG_DEFAULT) != 0 {
                sp.flags &= !INPUT_SPACE_FLAG_DEFAULT;
                prev_default_idx = Some(idx);
            }
        }
        let chosen = legacy_idx
            .or(prev_default_idx)
            .or_else(|| if self.spaces.is_empty() { None } else { Some(0) });
        if let Some(idx) = chosen {
            self.spaces[idx].flags |= INPUT_SPACE_FLAG_DEFAULT;
        }
    }

    /// Matches `CMouseConfig::FindInputSpace` (`0x172400`).
    fn find_mouse_input_space(&mut self) {
        let want_default = self.mouse_requested_id == DEFAULT_MOUSE_LUID;
        let mut matched: Option<u64> = None;
        let mut fallback: Option<u64> = None;

        for sp in &self.spaces {
            if want_default {
                if (sp.flags & INPUT_SPACE_FLAG_DEFAULT) != 0 {
                    matched = Some(sp.id);
                    break;
                }
            } else if sp.id == self.mouse_requested_id {
                matched = Some(sp.id);
                break;
            }
            if (sp.flags & INPUT_SPACE_FLAG_DEFAULT) != 0 || fallback.is_none() {
                fallback = Some(sp.id);
            }
        }

        self.mouse_active_id = matched.or(fallback).unwrap_or(LEGACY_SPACE_LUID);
    }

    fn default_space_id(&self) -> u64 {
        self.spaces
            .iter()
            .find(|sp| (sp.flags & INPUT_SPACE_FLAG_DEFAULT) != 0)
            .or_else(|| self.spaces.first())
            .map(|sp| sp.id)
            .unwrap_or(LEGACY_SPACE_LUID)
    }

    /// Clears any explicit pointer-device overrides targeting an input space
    /// that no longer exists, matching `rimSetPointerDeviceOutputConfig`
    /// (`0x7365b..0x7366a`).
    fn reconcile_device_overrides(&mut self) {
        self.device_overrides
            .retain(|_, ov| self.spaces.iter().any(|sp| sp.id == ov.space_id));
    }

    fn configure(&mut self, space_id: u64, mut regions: Vec<StoredRegion>) {
        self.ensure_initialized();
        if self.is_legacy_only {
            self.is_legacy_only = false;
            self.spaces.clear();
        }
        self.spaces.retain(|sp| sp.id != space_id);
        if !regions.is_empty() {
            process_regions(&mut regions);
            self.spaces.push(StoredInputSpace {
                id: space_id,
                flags: 0,
                is_legacy: false,
                regions,
            });
        }
        self.ensure_input_space();
        self.find_default_input_space();
        self.find_mouse_input_space();
        self.reconcile_device_overrides();
    }

    fn pointer_device_space_id(&self, dev_handle: usize) -> u64 {
        if let Some(ov) = self.device_overrides.get(&dev_handle) {
            if self.spaces.iter().any(|sp| sp.id == ov.space_id) {
                return ov.space_id;
            }
        }
        self.default_space_id()
    }
}

/// Checks whether `handle` identifies a live guest pointer device enumerated by
/// `user32::input::GetPointerDevices`, preserving `LastError`.
unsafe fn is_live_pointer_device(handle: usize) -> bool {
    if handle == 0 || handle == usize::MAX {
        return false;
    }
    let saved = teb::last_error();
    let mut count = 0u32;
    if input::GetPointerDevices(&mut count, null_mut()) == FALSE || count == 0 {
        teb::set_last_error(saved);
        return false;
    }
    let mut buf = vec![std::mem::zeroed::<PointerDeviceInfo>(); count as usize];
    let ok = input::GetPointerDevices(&mut count, buf.as_mut_ptr().cast::<u8>()) != FALSE;
    teb::set_last_error(saved);
    if !ok {
        return false;
    }
    buf.truncate(count as usize);
    buf.iter().any(|d| d.handle == handle)
}

unsafe fn read_guest_bytes_exact(ptr: *const u8, dst: &mut [u8]) -> bool {
    if ptr.is_null() || !memory::guest_io_accessible(ptr as usize, dst.len(), false) {
        return false;
    }
    memory::read_guest_io_bytes(ptr, dst).is_ok()
}

unsafe fn write_guest_bytes_exact(ptr: *mut u8, src: &[u8]) -> bool {
    if ptr.is_null() || !memory::guest_io_accessible(ptr as usize, src.len(), true) {
        return false;
    }
    memory::write_guest_io_bytes(ptr, src).is_ok()
}

fn uniform_space_dpi_mode_enabled() -> bool {
    matches!(
        advapi32::registry_dword(true, DWM_REG_SUBKEY, UNIFORM_SPACE_DPI_VALUE),
        Ok(Some(v)) if v != 0
    )
}

/// Computes uniform-space monitor rects for a horizontal stripe of monitors,
/// matching `win32kbase!CalculateUniformSpaceMapping` (`0x14b9a4`) and
/// `win32kbase!MapMonitorToUnifromSpaceInStripe` (`0x1de0c8`).
fn compute_uniform_space_rects(monitors: &[(usize, RECT, u32)]) -> Option<Vec<(usize, RECT)>> {
    let n = monitors.len();
    if n == 0 {
        return None;
    }

    // Stable ascending sort by pixel `rect.left` (`0x14ba0e..0x14ba5f`).
    let mut order: Vec<usize> = (0..n).collect();
    if n > 1 {
        loop {
            let mut swapped = false;
            for i in 0..(n - 1) {
                if monitors[order[i]].1.left > monitors[order[i + 1]].1.left {
                    order.swap(i, i + 1);
                    swapped = true;
                }
            }
            if !swapped {
                break;
            }
        }
    }

    // Verify horizontal stripe contiguity and locate the `(0, 0)` origin monitor
    // (`0x14ba69..0x14baba`).
    let mut origin_pos = 0usize;
    for i in 0..(n - 1) {
        let cur = monitors[order[i]].1;
        let next = monitors[order[i + 1]].1;
        if cur.right != next.left {
            return None;
        }
        if cur.left == 0 && cur.top == 0 {
            origin_pos = i;
        } else if next.left == 0 && next.top == 0 {
            origin_pos = i + 1;
        }
    }

    let scaled_extent = |idx: usize| -> (i32, i32) {
        let (_, r, dpi) = monitors[idx];
        let eff_dpi = dpi.max(DEFAULT_DPI as u32) as f32;
        let factor = (DEFAULT_DPI as f32) / eff_dpi;
        let px_w = r.right.wrapping_sub(r.left) as f32;
        let px_h = r.bottom.wrapping_sub(r.top) as f32;
        let u_w = (px_w * factor + 0.5f32) as i32;
        let u_h = (px_h * factor + 0.5f32) as i32;
        (u_w, u_h)
    };

    let mut mapped = vec![RECT::default(); n];

    // Map anchor monitor at x = 0 (`0x14babc..0x14bad1`).
    let (aw, ah) = scaled_extent(order[origin_pos]);
    mapped[order[origin_pos]] = RECT {
        left: 0,
        top: 0,
        right: aw,
        bottom: ah,
    };

    // Map monitors right of anchor (`0x14bad1..0x14bb03`).
    for pos in (origin_pos + 1)..n {
        let prev_right = mapped[order[pos - 1]].right;
        let (w, h) = scaled_extent(order[pos]);
        mapped[order[pos]] = RECT {
            left: prev_right,
            top: 0,
            right: prev_right.wrapping_add(w),
            bottom: h,
        };
    }

    // Map monitors left of anchor (`0x14bb03..0x14bb27`).
    for pos in (0..origin_pos).rev() {
        let next_left = mapped[order[pos + 1]].left;
        let (w, h) = scaled_extent(order[pos]);
        let left = next_left.wrapping_sub(w);
        mapped[order[pos]] = RECT {
            left,
            top: 0,
            right: next_left,
            bottom: h,
        };
    }

    Some(
        monitors
            .iter()
            .enumerate()
            .map(|(i, &(hmon, _, _))| (hmon, mapped[i]))
            .collect(),
    )
}

/// Configures or deletes a guest-local input space (`win32kbase.sys` `0x1d0c10`).
pub unsafe extern "win64" fn NtConfigureInputSpace(
    input_space: *const u8,
    regions: *const u8,
    region_count: u32,
) -> BOOL {
    let byte_len = if region_count != 0 {
        let Some(total) = (region_count as u64).checked_mul(INPUT_SPACE_REGION_SIZE as u64) else {
            return fail(err::ERROR_INVALID_PARAMETER);
        };
        if total > u32::MAX as u64 {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        total as usize
    } else {
        0
    };

    let mut hdr = [0u8; INPUT_SPACE_SIZE];
    if !read_guest_bytes_exact(input_space, &mut hdr) {
        return fail(err::ERROR_NOACCESS);
    }
    let space_id = read_u64_le(&hdr, 0x00);
    let space_flags = read_u32_le(&hdr, 0x08);

    let mut raw_regions = Vec::new();
    if byte_len != 0 {
        // Native x64 kernel enforces 4-byte alignment on `regions` (`0x1d0d50..0x1d0d58`).
        if (regions as usize) & 3 != 0 {
            return fail(err::ERROR_NOACCESS);
        }
        if regions.is_null() || !memory::guest_io_accessible(regions as usize, byte_len, false) {
            return fail(err::ERROR_NOACCESS);
        }
        raw_regions.resize(byte_len, 0u8);
        if memory::read_guest_io_bytes(regions, &mut raw_regions).is_err() {
            return fail(err::ERROR_NOACCESS);
        }
    }

    if !validate_input_space(space_id, space_flags, &raw_regions) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    let stored_regions: Vec<StoredRegion> = raw_regions
        .chunks_exact(INPUT_SPACE_REGION_SIZE)
        .map(|chunk| {
            let mut raw = [0u8; INPUT_SPACE_REGION_SIZE];
            raw.copy_from_slice(chunk);
            StoredRegion { raw }
        })
        .collect();

    let mut state = INPUT_SPACE_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.configure(space_id, stored_regions);
    TRUE
}

/// Finds the first `INPUT_SPACE_REGION` (`0xc8` bytes) within `space_id`
/// containing by-value `POINT` `pt` (`win32kbase.sys` `0x1d0f70`).
pub unsafe extern "win64" fn NtInputSpaceRegionFromPoint(
    space_id: u64,
    pt: u64,
    out_region: *mut u8,
) -> BOOL {
    let x = (pt & 0xffff_ffff) as u32 as i32;
    let y = (pt >> 32) as u32 as i32;

    let hit_bytes = {
        let mut state = INPUT_SPACE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.ensure_initialized();
        state
            .spaces
            .iter()
            .find(|sp| sp.id == space_id)
            .and_then(|sp| sp.regions.iter().find(|r| r.contains_point(x, y)))
            .map(|r| r.raw)
    };

    let Some(raw) = hit_bytes else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    if !write_guest_bytes_exact(out_region, &raw) {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

/// Binds the guest mouse/cursor input space to `space_id` (`0` = default input
/// space; `win32kbase.sys` `0x1d2370`).
pub unsafe extern "win64" fn NtSetCursorInputSpace(space_id: u64) -> BOOL {
    let mut state = INPUT_SPACE_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_initialized();
    state.mouse_requested_id = space_id;
    state.find_mouse_input_space();
    TRUE
}

/// Associates or clears a guest pointer device's explicit input-space binding
/// (`win32kbase.sys` `0x1d2480`).
pub unsafe extern "win64" fn NtSetPointerDeviceInputSpace(
    device: HANDLE,
    space_id: *const u64,
    bounds: *const RECT,
) -> BOOL {
    let dev_handle = device as usize;
    if !is_live_pointer_device(dev_handle) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    let parsed_space = if space_id.is_null() {
        None
    } else {
        let mut buf = [0u8; LUID_SIZE];
        if !read_guest_bytes_exact(space_id.cast(), &mut buf) {
            return fail(err::ERROR_NOACCESS);
        }
        Some(u64::from_le_bytes(buf))
    };

    let parsed_bounds = if bounds.is_null() {
        None
    } else {
        let mut buf = [0u8; RECT_SIZE];
        if !read_guest_bytes_exact(bounds.cast(), &mut buf) {
            return fail(err::ERROR_NOACCESS);
        }
        Some(decode_rect_le(&buf))
    };

    let mut state = INPUT_SPACE_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_initialized();

    match parsed_space {
        None => {
            state.device_overrides.remove(&dev_handle);
            TRUE
        }
        Some(luid) => {
            if !state.spaces.iter().any(|sp| sp.id == luid) {
                return fail(err::ERROR_INVALID_PARAMETER);
            }
            state.device_overrides.insert(
                dev_handle,
                PointerDeviceOverride {
                    space_id: luid,
                    _bounds: parsed_bounds,
                },
            );
            TRUE
        }
    }
}

/// Queries the active input-space `LUID` for the mouse (`INVALID_HANDLE_VALUE`
/// or mouse raw-input handle) or a live guest pointer device
/// (`win32kbase.sys` `0x1d40f0`).
pub unsafe extern "win64" fn NtUserGetPointerDeviceInputSpace(
    device: HANDLE,
    out_luid: *mut u64,
) -> BOOL {
    let dev_handle = device as usize;
    let is_mouse = device == INVALID_HANDLE_VALUE
        || matches!(
            input::resolve_raw_input_device(dev_handle),
            Some(RawInputDeviceKind::Mouse)
        );
    if !is_mouse && !is_live_pointer_device(dev_handle) {
        return fail(err::ERROR_INVALID_HANDLE);
    }

    let luid = {
        let mut state = INPUT_SPACE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.ensure_initialized();
        if is_mouse {
            state.mouse_active_id
        } else {
            state.pointer_device_space_id(dev_handle)
        }
    };

    if !write_guest_bytes_exact(out_luid.cast(), &luid.to_le_bytes()) {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

/// Enables process-wide OneCore transform mode (`win32kbase.sys` `0x1d0f30`).
pub unsafe extern "win64" fn NtEnableOneCoreTransformMode() -> BOOL {
    ONE_CORE_TRANSFORM_MODE.store(true, Ordering::Release);
    TRUE
}

/// Queries whether process-wide OneCore transform mode has been enabled
/// (`win32kbase.sys` `0x148210`).
pub unsafe extern "win64" fn NtIsOneCoreTransformMode() -> BOOL {
    if ONE_CORE_TRANSFORM_MODE.load(Ordering::Acquire) {
        TRUE
    } else {
        FALSE
    }
}

/// Queries the uniform-space DPI mapping `RECT` for `hmonitor` when
/// `HKLM\Software\Microsoft\Windows\DWM\UniformSpaceDpiMode` is non-zero and
/// guest monitors form a contiguous horizontal stripe (`win32kbase.sys`
/// `0xdc100`).
pub unsafe extern "win64" fn NtUserGetUniformSpaceMapping(
    hmonitor: HANDLE,
    out_rect: *mut RECT,
) -> BOOL {
    let hmon = hmonitor as usize;
    if monitor::monitor_bounds(hmon).is_none() {
        return fail(ERROR_INVALID_MONITOR_HANDLE);
    }

    if !uniform_space_dpi_mode_enabled() {
        return FALSE;
    }

    let mons = display::monitors();
    let entries: Vec<(usize, RECT, u32)> = mons
        .iter()
        .filter_map(|m| {
            let h = monitor::hmonitor_for_id(m.id);
            if h == 0 {
                return None;
            }
            let rect = monitor::monitor_bounds(h).unwrap_or(m.rect);
            let dpi = monitor::dpi_for_monitor(h).unwrap_or_else(|| m.dpi());
            Some((h, rect, dpi))
        })
        .collect();

    let Some(mapped) = compute_uniform_space_rects(&entries) else {
        return FALSE;
    };
    let Some((_, rect)) = mapped.into_iter().find(|&(h, _)| h == hmon) else {
        return FALSE;
    };

    let mut raw = [0u8; RECT_SIZE];
    write_rect_le(&mut raw, 0, rect);
    if !write_guest_bytes_exact(out_rect.cast(), &raw) {
        return fail(err::ERROR_NOACCESS);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW,
    };
    use crate::strings::to_wide_z;
    use crate::user32::input::{
        CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, FAKE_KEYBOARD_DEVICE,
        FAKE_MOUSE_DEVICE,
    };
    use crate::user32::TEST_SERIAL;
    use std::ptr::null;

    const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_DWORD: u32 = 4;
    const PT_TOUCH: u32 = 2;
    const PT_PEN: u32 = 3;
    const POINTER_FEEDBACK_NONE: u32 = 3;

    fn pack_point(x: i32, y: i32) -> u64 {
        (x as u32 as u64) | ((y as u32 as u64) << 32)
    }

    fn make_space_hdr(id: u64, flags: u32) -> [u8; INPUT_SPACE_SIZE] {
        let mut buf = [0u8; INPUT_SPACE_SIZE];
        buf[0x00..0x08].copy_from_slice(&id.to_le_bytes());
        buf[0x08..0x0c].copy_from_slice(&flags.to_le_bytes());
        buf
    }

    fn make_display_region(
        out: RECT,
        flags: u32,
        dpi: u16,
        raw_dpi: u16,
        orient: u32,
        mode: RECT,
        content: RECT,
    ) -> [u8; INPUT_SPACE_REGION_SIZE] {
        let mut buf = [0u8; INPUT_SPACE_REGION_SIZE];
        write_rect_le(&mut buf, 0x00, out);
        buf[0x10..0x14].copy_from_slice(&flags.to_le_bytes());
        buf[0x14..0x16].copy_from_slice(&dpi.to_le_bytes());
        buf[0x16..0x18].copy_from_slice(&raw_dpi.to_le_bytes());
        buf[0xa4..0xa8].copy_from_slice(&orient.to_le_bytes());
        write_rect_le(&mut buf, 0xa8, mode);
        write_rect_le(&mut buf, 0xb8, content);
        buf
    }

    fn make_virtual_region(
        out: RECT,
        flags: u32,
        dpi: u16,
        raw_dpi: u16,
    ) -> [u8; INPUT_SPACE_REGION_SIZE] {
        let mut buf = [0u8; INPUT_SPACE_REGION_SIZE];
        write_rect_le(&mut buf, 0x00, out);
        buf[0x10..0x14].copy_from_slice(&flags.to_le_bytes());
        buf[0x14..0x16].copy_from_slice(&dpi.to_le_bytes());
        buf[0x16..0x18].copy_from_slice(&raw_dpi.to_le_bytes());
        buf
    }

    fn reset_space_state() {
        let mut state = INPUT_SPACE_STATE.lock().unwrap_or_else(|e| e.into_inner());
        *state = InputSpaceState::default();
    }

    struct SavedDwmUniformDword {
        hkey: HANDLE,
        name: Vec<u16>,
        prev: Option<(u32, Vec<u8>)>,
    }

    impl SavedDwmUniformDword {
        unsafe fn set(value: Option<u32>) -> Self {
            let sub = to_wide_z(DWM_REG_SUBKEY);
            let name = to_wide_z(UNIFORM_SPACE_DPI_VALUE);
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ | KEY_WRITE,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                0
            );
            let mut ty = 0u32;
            let mut len = 0u32;
            let prev = if RegQueryValueExW(
                hkey,
                name.as_ptr(),
                null_mut(),
                &mut ty,
                null_mut(),
                &mut len,
            ) == 0
            {
                let mut data = vec![0u8; len as usize];
                if RegQueryValueExW(
                    hkey,
                    name.as_ptr(),
                    null_mut(),
                    &mut ty,
                    data.as_mut_ptr(),
                    &mut len,
                ) == 0
                {
                    data.truncate(len as usize);
                    Some((ty, data))
                } else {
                    None
                }
            } else {
                None
            };

            match value {
                Some(v) => {
                    let bytes = v.to_le_bytes();
                    assert_eq!(
                        RegSetValueExW(
                            hkey,
                            name.as_ptr(),
                            0,
                            REG_DWORD,
                            bytes.as_ptr(),
                            bytes.len() as u32,
                        ),
                        0
                    );
                }
                None => {
                    let _ = RegDeleteValueW(hkey, name.as_ptr());
                }
            }

            Self { hkey, name, prev }
        }
    }

    impl Drop for SavedDwmUniformDword {
        fn drop(&mut self) {
            unsafe {
                match &self.prev {
                    Some((ty, data)) => {
                        let _ = RegSetValueExW(
                            self.hkey,
                            self.name.as_ptr(),
                            0,
                            *ty,
                            data.as_ptr(),
                            data.len() as u32,
                        );
                    }
                    None => {
                        let _ = RegDeleteValueW(self.hkey, self.name.as_ptr());
                    }
                }
                let _ = RegCloseKey(self.hkey);
            }
        }
    }

    #[test]
    fn configure_query_cursor_and_pointer_device_lifecycle() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_space_state();

        unsafe {
            // 1. Default state starts on LEGACY_SPACE_LUID.
            let mut luid = 0u64;
            teb::set_last_error(0x1020_0001);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &mut luid),
                TRUE
            );
            assert_eq!(luid, LEGACY_SPACE_LUID);
            assert_eq!(teb::last_error(), 0x1020_0001);

            luid = 0;
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(FAKE_MOUSE_DEVICE as HANDLE, &mut luid),
                TRUE
            );
            assert_eq!(luid, LEGACY_SPACE_LUID);

            // Legacy space is queryable by point on the primary guest monitor.
            let mon_rect = monitor::primary_rect();
            let mut legacy_reg = [0u8; INPUT_SPACE_REGION_SIZE];
            assert_eq!(
                NtInputSpaceRegionFromPoint(
                    LEGACY_SPACE_LUID,
                    pack_point(mon_rect.left, mon_rect.top),
                    legacy_reg.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(read_i32_le(&legacy_reg, 0x00), mon_rect.left);
            assert_eq!(read_i32_le(&legacy_reg, 0x04), mon_rect.top);
            assert_ne!(read_u32_le(&legacy_reg, 0x10) & REGION_FLAG_PRIMARY, 0);

            // 2. Configure two custom spaces: display-backed + virtual non-display.
            let space_a: u64 = 0x0000_0102_0000_000a;
            let space_b: u64 = 0x0000_0102_0000_000b;
            let hdr_a = make_space_hdr(space_a, 0);
            let hdr_b = make_space_hdr(space_b, 0);

            // Region 0: dpi=0, raw_dpi=144 -> normalized to dpi=144, raw_dpi=144.
            // Region 1: contains (0, 0), dpi=120, raw_dpi=0 -> normalized raw_dpi=120 & gets primary bit 0.
            let mut regs_a = [[0u8; INPUT_SPACE_REGION_SIZE]; 2];
            regs_a[0] = make_display_region(
                RECT::new(100, 50, 500, 350),
                REGION_FLAG_DISPLAY,
                0,
                144,
                1,
                RECT::new(0, 0, 400, 300),
                RECT::new(0, 0, 400, 300),
            );
            regs_a[1] = make_virtual_region(
                RECT::new(-100, -50, 100, 50),
                REGION_FLAG_NON_DISPLAY,
                120,
                0,
            );
            // Put tag bytes in panel-id payload to verify verbatim round-trip.
            regs_a[0][0x30..0x34].copy_from_slice(&0x102a_55aau32.to_le_bytes());

            let reg_b = make_display_region(
                RECT::new(600, 0, 1400, 600),
                REGION_FLAG_DISPLAY,
                192,
                192,
                2,
                RECT::new(0, 0, 800, 600),
                RECT::new(10, 20, 790, 580),
            );

            teb::set_last_error(0x1020_0002);
            assert_eq!(
                NtConfigureInputSpace(hdr_a.as_ptr(), regs_a.as_ptr().cast(), 2),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x1020_0002);

            assert_eq!(
                NtConfigureInputSpace(hdr_b.as_ptr(), reg_b.as_ptr(), 1),
                TRUE
            );

            // First configured space became default; legacy space was removed.
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_a);

            let mut out_reg = [0u8; INPUT_SPACE_REGION_SIZE];
            assert_eq!(
                NtInputSpaceRegionFromPoint(LEGACY_SPACE_LUID, pack_point(0, 0), out_reg.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Hit region 0 of space_a (check normalized DPI & preserved payload).
            assert_eq!(
                NtInputSpaceRegionFromPoint(space_a, pack_point(100, 50), out_reg.as_mut_ptr()),
                TRUE
            );
            assert_eq!(read_u16_le(&out_reg, 0x14), 144);
            assert_eq!(read_u16_le(&out_reg, 0x16), 144);
            assert_eq!(read_u32_le(&out_reg, 0x10) & REGION_FLAG_PRIMARY, 0);
            assert_eq!(read_u32_le(&out_reg, 0x30), 0x102a_55aa);

            // Half-open boundary at (500, 50) misses.
            assert_eq!(
                NtInputSpaceRegionFromPoint(space_a, pack_point(500, 50), out_reg.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Hit region 1 at (0, 0) -> normalized raw_dpi=120 and primary bit 0 set.
            assert_eq!(
                NtInputSpaceRegionFromPoint(space_a, pack_point(0, 0), out_reg.as_mut_ptr()),
                TRUE
            );
            assert_eq!(read_u16_le(&out_reg, 0x14), 120);
            assert_eq!(read_u16_le(&out_reg, 0x16), 120);
            assert_ne!(read_u32_le(&out_reg, 0x10) & REGION_FLAG_PRIMARY, 0);

            // 3. Cursor binding: space_b -> unknown (falls back to default space_a) -> 0 (default).
            teb::set_last_error(0x1020_0003);
            assert_eq!(NtSetCursorInputSpace(space_b), TRUE);
            assert_eq!(teb::last_error(), 0x1020_0003);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_b);

            let future_space: u64 = 0x0000_0102_0000_000c;
            assert_eq!(NtSetCursorInputSpace(future_space), TRUE);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_a);

            // Configuring `future_space` automatically activates the pending mouse binding.
            let hdr_c = make_space_hdr(future_space, 0);
            let reg_c = make_virtual_region(
                RECT::new(0, 0, 200, 200),
                REGION_FLAG_NON_DISPLAY,
                0,
                0,
            );
            assert_eq!(
                NtConfigureInputSpace(hdr_c.as_ptr(), reg_c.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &mut luid),
                TRUE
            );
            assert_eq!(luid, future_space);

            // Reset cursor to default space (0).
            assert_eq!(NtSetCursorInputSpace(DEFAULT_MOUSE_LUID), TRUE);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_a);

            // 4. Pointer device binding via live synthetic touch & pen devices.
            let touch = CreateSyntheticPointerDevice(PT_TOUCH, 4, POINTER_FEEDBACK_NONE);
            let pen = CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(touch, 0);
            assert_ne!(pen, 0);

            // Initially inherits default space_a.
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(touch as HANDLE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_a);

            // Bind touch -> space_b with bounds; pen remains on default space_a.
            let bounds = RECT::new(600, 0, 1000, 400);
            teb::set_last_error(0x1020_0004);
            assert_eq!(
                NtSetPointerDeviceInputSpace(touch as HANDLE, &space_b, &bounds),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x1020_0004);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(touch as HANDLE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_b);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(pen as HANDLE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_a);

            // Unknown space ID fails with ERROR_INVALID_PARAMETER without disturbing existing binding.
            let missing_space: u64 = 0x0000_0102_0000_9999;
            assert_eq!(
                NtSetPointerDeviceInputSpace(touch as HANDLE, &missing_space, null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(touch as HANDLE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_b);

            // Deleting space_b reconciles touch override back to default space_a.
            assert_eq!(NtConfigureInputSpace(hdr_b.as_ptr(), null(), 0), TRUE);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(touch as HANDLE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_a);

            // Bind pen -> future_space, then clear with NULL space_id.
            assert_eq!(
                NtSetPointerDeviceInputSpace(pen as HANDLE, &future_space, null()),
                TRUE
            );
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(pen as HANDLE, &mut luid),
                TRUE
            );
            assert_eq!(luid, future_space);
            assert_eq!(
                NtSetPointerDeviceInputSpace(pen as HANDLE, null(), null()),
                TRUE
            );
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(pen as HANDLE, &mut luid),
                TRUE
            );
            assert_eq!(luid, space_a);

            // 5. Deleting remaining spaces restores LEGACY_SPACE_LUID.
            assert_eq!(NtConfigureInputSpace(hdr_a.as_ptr(), null(), 0), TRUE);
            assert_eq!(NtConfigureInputSpace(hdr_c.as_ptr(), null(), 0), TRUE);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &mut luid),
                TRUE
            );
            assert_eq!(luid, LEGACY_SPACE_LUID);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(touch as HANDLE, &mut luid),
                TRUE
            );
            assert_eq!(luid, LEGACY_SPACE_LUID);

            DestroySyntheticPointerDevice(touch);
            DestroySyntheticPointerDevice(pen);

            // Destroyed handle is immediately rejected.
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(touch as HANDLE, &mut luid),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                NtSetPointerDeviceInputSpace(touch as HANDLE, null(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }

        reset_space_state();
    }

    #[test]
    fn validation_alignment_and_error_paths() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_space_state();

        unsafe {
            // Null input_space -> ERROR_NOACCESS.
            assert_eq!(NtConfigureInputSpace(null(), null(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Overflowing region_count -> ERROR_INVALID_PARAMETER.
            let valid_hdr = make_space_hdr(0x1234, 0);
            assert_eq!(
                NtConfigureInputSpace(valid_hdr.as_ptr(), null(), 0x0200_0000),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Misaligned regions pointer -> ERROR_NOACCESS (STATUS_DATATYPE_MISALIGNMENT).
            let mut unaligned_buf = [0u8; INPUT_SPACE_REGION_SIZE + 8];
            let reg = make_virtual_region(
                RECT::new(0, 0, 100, 100),
                REGION_FLAG_NON_DISPLAY,
                96,
                96,
            );
            unaligned_buf[1..1 + INPUT_SPACE_REGION_SIZE].copy_from_slice(&reg);
            assert_eq!(
                NtConfigureInputSpace(valid_hdr.as_ptr(), unaligned_buf.as_ptr().add(1), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Rejected LEGACY_SPACE_LUID and non-zero space flags.
            let legacy_hdr = make_space_hdr(LEGACY_SPACE_LUID, 0);
            assert_eq!(NtConfigureInputSpace(legacy_hdr.as_ptr(), null(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let bad_flags_hdr = make_space_hdr(0x1234, 1);
            assert_eq!(NtConfigureInputSpace(bad_flags_hdr.as_ptr(), null(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Both display & non-display flags set -> invalid; neither set -> invalid.
            let mut aligned_reg = [0u32; INPUT_SPACE_REGION_SIZE / 4];
            let reg_bytes: &mut [u8] = std::slice::from_raw_parts_mut(
                aligned_reg.as_mut_ptr().cast::<u8>(),
                INPUT_SPACE_REGION_SIZE,
            );

            reg_bytes.copy_from_slice(&make_virtual_region(
                RECT::new(0, 0, 100, 100),
                REGION_FLAG_DISPLAY | REGION_FLAG_NON_DISPLAY,
                96,
                96,
            ));
            assert_eq!(
                NtConfigureInputSpace(valid_hdr.as_ptr(), reg_bytes.as_ptr(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            reg_bytes.copy_from_slice(&make_virtual_region(
                RECT::new(0, 0, 100, 100),
                0,
                96,
                96,
            ));
            assert_eq!(
                NtConfigureInputSpace(valid_hdr.as_ptr(), reg_bytes.as_ptr(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // DPI in 1..=95 rejected.
            reg_bytes.copy_from_slice(&make_virtual_region(
                RECT::new(0, 0, 100, 100),
                REGION_FLAG_NON_DISPLAY,
                95,
                96,
            ));
            assert_eq!(
                NtConfigureInputSpace(valid_hdr.as_ptr(), reg_bytes.as_ptr(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Non-display region allows 1D line (width == 0, height > 0) but rejects (0, 0).
            reg_bytes.copy_from_slice(&make_virtual_region(
                RECT::new(10, 10, 10, 10),
                REGION_FLAG_NON_DISPLAY,
                96,
                96,
            ));
            assert_eq!(
                NtConfigureInputSpace(valid_hdr.as_ptr(), reg_bytes.as_ptr(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            reg_bytes.copy_from_slice(&make_virtual_region(
                RECT::new(10, 10, 10, 50),
                REGION_FLAG_NON_DISPLAY,
                96,
                96,
            ));
            assert_eq!(
                NtConfigureInputSpace(valid_hdr.as_ptr(), reg_bytes.as_ptr(), 1),
                TRUE
            );

            // Display region orientation out of 1..=4 or content outside mode rejected.
            reg_bytes.copy_from_slice(&make_display_region(
                RECT::new(0, 0, 200, 100),
                REGION_FLAG_DISPLAY,
                96,
                96,
                5,
                RECT::new(0, 0, 200, 100),
                RECT::new(0, 0, 200, 100),
            ));
            assert_eq!(
                NtConfigureInputSpace(valid_hdr.as_ptr(), reg_bytes.as_ptr(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            reg_bytes.copy_from_slice(&make_display_region(
                RECT::new(0, 0, 200, 100),
                REGION_FLAG_DISPLAY,
                96,
                96,
                1,
                RECT::new(0, 0, 200, 100),
                RECT::new(0, 0, 201, 100),
            ));
            assert_eq!(
                NtConfigureInputSpace(valid_hdr.as_ptr(), reg_bytes.as_ptr(), 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid/keyboard/null handles on Get/SetPointerDeviceInputSpace.
            let mut luid = 0u64;
            assert_eq!(NtUserGetPointerDeviceInputSpace(null_mut(), &mut luid), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(FAKE_KEYBOARD_DEVICE as HANDLE, &mut luid),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(
                NtSetPointerDeviceInputSpace(FAKE_MOUSE_DEVICE as HANDLE, null(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtSetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, null(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Unaligned `input_space` header is allowed (unlike `regions`, which requires 4-byte alignment).
            let mut unaligned_hdr = [0x5au8; INPUT_SPACE_SIZE + 2];
            unaligned_hdr[1..1 + INPUT_SPACE_SIZE].copy_from_slice(&make_space_hdr(0x1235, 0));
            let mut aligned_valid_reg = [0u32; INPUT_SPACE_REGION_SIZE / 4];
            let valid_reg_bytes: &mut [u8] = std::slice::from_raw_parts_mut(
                aligned_valid_reg.as_mut_ptr().cast::<u8>(),
                INPUT_SPACE_REGION_SIZE,
            );
            valid_reg_bytes.copy_from_slice(&make_virtual_region(
                RECT::new(10, 20, 110, 120),
                REGION_FLAG_NON_DISPLAY,
                96,
                96,
            ));
            assert_eq!(
                NtConfigureInputSpace(
                    unaligned_hdr.as_ptr().add(1),
                    valid_reg_bytes.as_ptr(),
                    1,
                ),
                TRUE
            );
            assert_eq!(unaligned_hdr[0], 0x5a);
            assert_eq!(unaligned_hdr[INPUT_SPACE_SIZE + 1], 0x5a);

            // RegionFromPoint: miss with NULL out_region returns ERROR_INVALID_PARAMETER;
            // hit with NULL out_region returns ERROR_NOACCESS; unaligned out_region succeeds.
            assert_eq!(
                NtInputSpaceRegionFromPoint(0x1235, pack_point(0, 0), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtInputSpaceRegionFromPoint(0x1235, pack_point(25, 35), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            let mut unaligned_reg_out = [0x3cu8; INPUT_SPACE_REGION_SIZE + 2];
            assert_eq!(
                NtInputSpaceRegionFromPoint(
                    0x1235,
                    pack_point(25, 35),
                    unaligned_reg_out.as_mut_ptr().add(1),
                ),
                TRUE
            );
            assert_eq!(unaligned_reg_out[0], 0x3c);
            assert_eq!(unaligned_reg_out[INPUT_SPACE_REGION_SIZE + 1], 0x3c);
            assert_eq!(read_i32_le(&unaligned_reg_out[1..], 0x00), 10);
            assert_eq!(read_i32_le(&unaligned_reg_out[1..], 0x04), 20);

            // Unaligned output pointer works for GetPointerDeviceInputSpace.
            let mut unaligned_luid = [0xa5u8; LUID_SIZE + 2];
            assert_eq!(
                NtUserGetPointerDeviceInputSpace(
                    INVALID_HANDLE_VALUE,
                    unaligned_luid.as_mut_ptr().add(1).cast(),
                ),
                TRUE
            );
            assert_eq!(unaligned_luid[0], 0xa5);
            assert_eq!(unaligned_luid[LUID_SIZE + 1], 0xa5);
        }

        reset_space_state();
    }

    #[test]
    fn onecore_transform_mode_and_uniform_space_mapping() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let prev_oct = ONE_CORE_TRANSFORM_MODE.swap(false, Ordering::AcqRel);

        unsafe {
            // OneCore transform mode: initially FALSE, TRUE after enable, LastError preserved.
            teb::set_last_error(0x1020_0010);
            assert_eq!(NtIsOneCoreTransformMode(), FALSE);
            assert_eq!(teb::last_error(), 0x1020_0010);
            assert_eq!(NtEnableOneCoreTransformMode(), TRUE);
            assert_eq!(NtIsOneCoreTransformMode(), TRUE);
            assert_eq!(teb::last_error(), 0x1020_0010);

            // UniformSpaceMapping: invalid HMONITOR -> ERROR_INVALID_MONITOR_HANDLE (0x5b5).
            let mut out = RECT::default();
            assert_eq!(NtUserGetUniformSpaceMapping(null_mut(), &mut out), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_MONITOR_HANDLE);

            // Valid primary HMONITOR: fails when UniformSpaceDpiMode == 0, succeeds when == 1.
            let mons = display::monitors();
            assert!(!mons.is_empty());
            let hmon = monitor::hmonitor_for_id(mons[0].id);
            assert_ne!(hmon, 0);

            {
                let _off = SavedDwmUniformDword::set(Some(0));
                teb::set_last_error(0x1020_0011);
                assert_eq!(
                    NtUserGetUniformSpaceMapping(hmon as HANDLE, null_mut()),
                    FALSE
                );
                assert_eq!(teb::last_error(), 0x1020_0011);
            }

            {
                let _on = SavedDwmUniformDword::set(Some(1));
                let entries: Vec<(usize, RECT, u32)> = mons
                    .iter()
                    .filter_map(|m| {
                        let h = monitor::hmonitor_for_id(m.id);
                        if h == 0 {
                            return None;
                        }
                        let r = monitor::monitor_bounds(h).unwrap_or(m.rect);
                        let dpi = monitor::dpi_for_monitor(h).unwrap_or_else(|| m.dpi());
                        Some((h, r, dpi))
                    })
                    .collect();
                let expected = compute_uniform_space_rects(&entries)
                    .and_then(|v| v.into_iter().find(|&(h, _)| h == hmon).map(|(_, r)| r));

                let mut unaligned = [0x5au8; RECT_SIZE + 2];
                teb::set_last_error(0x1020_0012);
                let ok = NtUserGetUniformSpaceMapping(
                    hmon as HANDLE,
                    unaligned.as_mut_ptr().add(1).cast(),
                );
                assert_eq!(teb::last_error(), 0x1020_0012);
                assert_eq!(unaligned[0], 0x5a);
                assert_eq!(unaligned[RECT_SIZE + 1], 0x5a);
                if let Some(exp_rect) = expected {
                    assert_eq!(ok, TRUE);
                    let got = decode_rect_le(&unaligned[1..1 + RECT_SIZE]);
                    assert_eq!(got, exp_rect);
                    assert!(got.right > got.left && got.bottom > got.top);

                    // Null output with enabled mode fails with ERROR_NOACCESS.
                    assert_eq!(
                        NtUserGetUniformSpaceMapping(hmon as HANDLE, null_mut()),
                        FALSE
                    );
                    assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
                } else {
                    assert_eq!(ok, FALSE);
                }
            }
        }

        // Pure stripe calculation: multi-monitor Retina + 1x + left monitor + non-contiguous gap.
        let stripe = compute_uniform_space_rects(&[
            (1, RECT::new(-1920, 0, 0, 1080), 96),
            (2, RECT::new(0, 0, 3840, 2160), 192),
            (3, RECT::new(3840, 0, 5280, 900), 144),
        ])
        .expect("contiguous horizontal stripe");
        assert_eq!(stripe[0], (1, RECT::new(-1920, 0, 0, 1080)));
        assert_eq!(stripe[1], (2, RECT::new(0, 0, 1920, 1080)));
        assert_eq!(stripe[2], (3, RECT::new(1920, 0, 2880, 600)));

        // Non-contiguous monitors cannot form a uniform stripe.
        assert!(compute_uniform_space_rects(&[
            (1, RECT::new(0, 0, 1920, 1080), 96),
            (2, RECT::new(2000, 0, 3920, 1080), 96),
        ])
        .is_none());

        ONE_CORE_TRANSFORM_MODE.store(prev_oct, Ordering::Release);
    }
}
