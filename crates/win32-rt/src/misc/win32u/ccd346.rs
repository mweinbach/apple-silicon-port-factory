//! Guest-local Win64 CCD path-functionalization implementation:
//! - `win32u!NtUserFunctionalizeDisplayConfig`
//! - `user32!#2620` (`FunctionalizeDisplayConfig`, unnamed ordinal export)
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against retail Windows 11 `10.0.26100.863` x64:
//! - `user32.dll` (`reference-ke1f8san/user32.dll`, PDB `cv-0l69yzw_/user32.pdb`):
//!   - Ordinal `#2620` (`FunctionalizeDisplayConfig`, RVA `0x65ad0..0x65b00`, unnamed):
//!     6-arg Win64 wrapper passing `(flags, num_paths, paths, state_token, broker_handle,
//!     out_topology_id)` to `win32u!NtUserFunctionalizeDisplayConfig` and tail-jumping to
//!     `ntdll!RtlNtStatusToDosError`.
//!   - `QueryDisplayConfig` internal->public converter (`0x3c4e0`) and `SetDisplayConfig`
//!     public->internal packer (`0x5ebf0`, `0x65d0c..0x662e0`): proves `source_pixel_format`
//!     at `+0x60` uses `D3DDDIFORMAT` (`21 = D3DDDIFMT_A8R8G8B8` for 32bpp), `+0x20..+0x50`
//!     is `DISPLAYCONFIG_VIDEO_SIGNAL_INFO`, and `+0x65` encodes virtualization bits.
//! - `win32u.dll` (`reference-7l7jm0tw/win32u.dll` ord `945` RVA `0x9550`;
//!   `reference-0yn_yhlg/win32u.dll` ord `391` RVA `0x4130`):
//!   exports `NtUserFunctionalizeDisplayConfig`.
//! - `win32kbase.sys` (`reference-pexk4xyk/win32kbase.sys`, PDB `shared166/win32kbase_26100.pdb`):
//!   - `NtUserFunctionalizeDisplayConfig` (RVA `0xccf0..0xd1ec`):
//!     - Probes/reads `*num_paths` (`1..=0x400`, else `STATUS_INVALID_PARAMETER = 0xC000000D`).
//!     - Probes `paths` for write (`count * 0xd8` bytes, 4-byte aligned on x64; misaligned ->
//!       `STATUS_DATATYPE_MISALIGNMENT = 0x80000002`, fault/null -> `STATUS_ACCESS_VIOLATION`).
//!     - Counts entries with bit 63 (`FLAG_ACTIVE`) set and requires `active_count == count`
//!       (else `STATUS_INVALID_PARAMETER`).
//!     - Requires non-null `out_topology_id` (`STATUS_INVALID_PARAMETER` if null) and probes 4
//!       bytes with 4-byte alignment.
//!     - If `state_token != NULL`, requires 4-byte alignment and reads `0x1c` bytes.
//!     - Calls `DrvFunctionalizeDisplayConfig(&count, kernel_paths, flags, broker_handle,
//!       &local_topology)` where `local_topology` is initialized to `0xFFFF_FFFF`; after
//!       `DrvFunctionalizeDisplayConfig` returns, copies `paths`, `*num_paths`, and
//!       `*out_topology_id` back to user space (and maps `STATUS_BUFFER_OVERFLOW` to
//!       `STATUS_BUFFER_TOO_SMALL`).
//!   - `DrvFunctionalizeDisplayConfig` (RVA `0xc964..0xcce3`):
//!     - Rejects `(flags & !0x7) != 0` and `(flags & 3) == 2` with `STATUS_INVALID_PARAMETER`.
//!     - Calls `DrvSetDisplayConfigValidateParams(count, paths, 0x8060, 0, true)` (`0x1dffcc`).
//!     - Allocates & converts `DISPLAYCONFIG_PATH_INFO_INTERNAL` (`0xd8`) into
//!       `D3DKMT_GETPATHSMODALITY` (`0x128` per path) via `ConvertDisplayConfigToPathModality`
//!       (`0x1bd6bc`) -> `ConvertDisplayConfigPathIntoExistingPathModalityAtIdx` (`0x15862c`).
//!     - Invokes `DXGK_WIN32K_INTERFACE+0x98` (`DxgkFunctionalizePathsModality`) and
//!       `DXGK_WIN32K_INTERFACE+0x2a8` (`DxgkConvertPathsModalityToDisplayConfig`).
//!   - `DrvSetDisplayConfigValidateParams` (`0x1dffcc..0x1e14bc`) &
//!     `ConvertDisplayConfigPathIntoExistingPathModalityAtIdx` (`0x15862c..0x158df0`):
//!     - Exact required input mask: `0x8004_7000_0000_0000` (bits 44, 45, 46, 50, 63).
//!     - Exact allowed input `flags` mask (`+0x00`, non-broker): `0x802C_F190_0183_0F8F`.
//!     - Exact allowed input `flags2` mask (`+0x08`): `0x0000_0180_0182_0B8F`, and must be a
//!       subset of `flags` (`(flags2 & flags) == flags2`).
//!     - Validates target virtualization byte (`+0x65` when bit 51 set), origin `(0, 0)` (when
//!       bit 11 set on sole active path), bit 8 vs bits 39/40 exclusivity (`0xC00000F2`),
//!       scanline ordering `1..=3` (`0xC00000F2`), non-zero vSync (`0xC00000F2`), non-zero
//!       virtual refresh rate + divider (`0xC00000F2`), desktop image clip rect bounds
//!       (`0xC00000F0` / `0xC00000F2`), scaling enum (`0x158df0`), and wire format (`0x1590d8`).
//! - `dxgkrnl.sys` (`reference-62l74852/dxgkrnl.sys`):
//!   - `DXGK_WIN32K_INTERFACE` initializer (`0x3b6151..0x3b654f`): `+0x98` = `0x382ee0`
//!     (`DxgkFunctionalizePathsModality` -> `0x3830b4` -> `0x38330c`), `+0x140` = `0x377e70`
//!     (scaling enum converter), `+0x2a8` = `0x3eda70` (`DxgkConvertPathsModalityToDisplayConfig`
//!     -> `0x2ae79c` reverse converter + `0x33a05c` topology ID).
//!   - Reverse conversion (`0x2ae79c..0x2aebf6` + `0x2afa50`): zeroes `flags2` (`+0x08`),
//!     re-emits exact populated field bits (`0x800C_F400_0183_0B87` with virtual mode enabled,
//!     `0x800C_F400_0103_0B87` with virtual mode disabled, plus preserved optional bits 3, 10,
//!     36; clears bits 39, 40, 53; does not set QueryDisplayConfig-only status bits 55..62).
//!
//! # Documented limits
//! - Supports `flags == 0`, one active guest display path (`*num_paths == 1`), null
//!   `state_token`, and null `broker_handle`.
//! - Valid non-zero retail flags (`1, 3, 4, 5, 7`), multi-path arrays (`count > 1`), non-null
//!   `state_token` (after alignment/read probe), non-null `broker_handle`, and display modes
//!   unsupported by the live guest display return `STATUS_NOT_SUPPORTED` (`ERROR_NOT_SUPPORTED`).
//! - Strictly read-only against guest display state (`user32::monitor`); zero host display
//!   side effects.

use crate::kernel32::memory;
use crate::types::{HANDLE, NTSTATUS};
use crate::user32::monitor;
use std::mem::{offset_of, size_of};

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_DATATYPE_MISALIGNMENT: NTSTATUS = 0x8000_0002u32 as NTSTATUS;
const STATUS_ACCESS_VIOLATION: NTSTATUS = 0xC000_0005u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BBu32 as NTSTATUS;
const STATUS_INVALID_PARAMETER_2: NTSTATUS = 0xC000_00F0u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER_4: NTSTATUS = 0xC000_00F2u32 as NTSTATUS;

const PATH_INFO_INTERNAL_SIZE: usize = 0xD8;
const STATE_TOKEN_SIZE: usize = 0x1C;
const MAX_PATH_COUNT: u32 = 0x400;

const DISPLAYCONFIG_TOPOLOGY_INTERNAL: u32 = 1;
const DISPLAYCONFIG_TOPOLOGY_EXTERNAL: u32 = 8;
const DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32: u32 = 0xFFFF_FFFF;

const DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL: u32 = 10;
const DISPLAYCONFIG_ROTATION_IDENTITY: u32 = 1;
const DISPLAYCONFIG_SCALING_IDENTITY: u32 = 1;
const DISPLAYCONFIG_SCALING_PREFERRED: u32 = 128;
const DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE: u32 = 1;
const D3DKMDT_VSS_OTHER: u32 = 255;
const D3DDDIFMT_R8G8B8: u32 = 20;
const D3DDDIFMT_A8R8G8B8: u32 = 21;
const D3DDDIFMT_R5G6B5: u32 = 23;
const D3DDDIFMT_P8: u32 = 41;
const DISPLAYCONFIG_COLOR_ENCODING_RGB: u32 = 0;

const DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_BASE_TYPE: u32 = 6;
const DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION: u32 = 7;

// Proven DISPLAYCONFIG_PATH_INFO_INTERNAL flag bits (win32kbase 0x15862c / 0x1e0ba5 & dxgkrnl 0x2ae79c).
const FLAG_TARGET_ACTIVE_TOTAL: u64 = 1 << 0;
const FLAG_TARGET_VSYNC: u64 = 1 << 1;
const FLAG_TARGET_SCANLINE: u64 = 1 << 2;
const FLAG_WIRE_FORMAT: u64 = 1 << 3;
const FLAG_TARGET_SIGNAL_EXT: u64 = 1 << 7;
const FLAG_TARGET_SIGNAL_ALL: u64 =
    FLAG_TARGET_ACTIVE_TOTAL | FLAG_TARGET_VSYNC | FLAG_TARGET_SCANLINE | FLAG_TARGET_SIGNAL_EXT;
const FLAG_SOURCE_MODE: u64 = 1 << 8;
const FLAG_ROTATION: u64 = 1 << 9;
const FLAG_SOURCE_META: u64 = 1 << 10;
const FLAG_POSITION: u64 = 1 << 11;
const FLAG_SCALING: u64 = 1 << 16;
const FLAG_CONTENT_SIZE: u64 = 1 << 17;
const FLAG_DESKTOP_IMAGE_CLIP: u64 = 1 << 23;
const FLAG_VIRTUAL_REFRESH: u64 = 1 << 24;
const FLAG_SKIP_CLIP_VALIDATE: u64 = 1 << 36;
const FLAG_PIXEL_FORMAT_ONLY: u64 = 1 << 39;
const FLAG_STEREO_ONLY: u64 = 1 << 40;
const FLAG_EFFECTIVE_SCALING: u64 = 1 << 42;
const FLAG_ADAPTER_LUID: u64 = 1 << 44;
const FLAG_SOURCE_ID: u64 = 1 << 45;
const FLAG_TARGET_ID: u64 = 1 << 46;
const FLAG_OUTPUT_TECH: u64 = 1 << 47;
const FLAG_CLONE_GROUP: u64 = 1 << 50;
const FLAG_VIRTUALIZATION: u64 = 1 << 51;
const FLAG_CONTENT_OVERRIDE: u64 = 1 << 53;
const FLAG_ACTIVE: u64 = 1 << 63;

const REQUIRED_INPUT_FLAGS: u64 =
    FLAG_ACTIVE | FLAG_CLONE_GROUP | FLAG_TARGET_ID | FLAG_SOURCE_ID | FLAG_ADAPTER_LUID;

const ALLOWED_INPUT_FLAGS: u64 = FLAG_TARGET_ACTIVE_TOTAL
    | FLAG_TARGET_VSYNC
    | FLAG_TARGET_SCANLINE
    | FLAG_WIRE_FORMAT
    | FLAG_TARGET_SIGNAL_EXT
    | FLAG_SOURCE_MODE
    | FLAG_ROTATION
    | FLAG_SOURCE_META
    | FLAG_POSITION
    | FLAG_SCALING
    | FLAG_CONTENT_SIZE
    | FLAG_DESKTOP_IMAGE_CLIP
    | FLAG_VIRTUAL_REFRESH
    | FLAG_SKIP_CLIP_VALIDATE
    | FLAG_PIXEL_FORMAT_ONLY
    | FLAG_STEREO_ONLY
    | FLAG_ADAPTER_LUID
    | FLAG_SOURCE_ID
    | FLAG_TARGET_ID
    | FLAG_OUTPUT_TECH
    | FLAG_CLONE_GROUP
    | FLAG_VIRTUALIZATION
    | FLAG_CONTENT_OVERRIDE
    | FLAG_ACTIVE;

const ALLOWED_INPUT_FLAGS2: u64 = FLAG_TARGET_ACTIVE_TOTAL
    | FLAG_TARGET_VSYNC
    | FLAG_TARGET_SCANLINE
    | FLAG_WIRE_FORMAT
    | FLAG_TARGET_SIGNAL_EXT
    | FLAG_SOURCE_MODE
    | FLAG_ROTATION
    | FLAG_POSITION
    | FLAG_CONTENT_SIZE
    | FLAG_DESKTOP_IMAGE_CLIP
    | FLAG_VIRTUAL_REFRESH
    | FLAG_PIXEL_FORMAT_ONLY
    | FLAG_STEREO_ONLY;

const BASE_OUTPUT_FLAGS: u64 = FLAG_ACTIVE
    | FLAG_VIRTUALIZATION
    | FLAG_CLONE_GROUP
    | FLAG_OUTPUT_TECH
    | FLAG_TARGET_ID
    | FLAG_SOURCE_ID
    | FLAG_ADAPTER_LUID
    | FLAG_EFFECTIVE_SCALING
    | FLAG_VIRTUAL_REFRESH
    | FLAG_CONTENT_SIZE
    | FLAG_SCALING
    | FLAG_POSITION
    | FLAG_ROTATION
    | FLAG_SOURCE_MODE
    | FLAG_TARGET_SIGNAL_ALL;

const REVERSE_PASSTHROUGH_FLAGS: u64 = FLAG_SOURCE_META | FLAG_SKIP_CLIP_VALIDATE | FLAG_ACTIVE;

/// Exact 216-byte (`0xD8`) `DISPLAYCONFIG_PATH_INFO_INTERNAL` layout proven from
/// `win32kbase!ConvertDisplayConfigPathIntoExistingPathModalityAtIdx` (`0x15862c`),
/// `dxgkrnl` reverse conversion (`0x2ae79c` + `0x2afa50`), and `user32` (`0x3c4e0`, `0x65d0c`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
struct DisplayConfigPathInfoInternal {
    flags: u64,
    flags2: u64,
    adapter_luid: u64,
    source_id: u32,
    target_id: u32,
    pixel_rate: u64,
    h_sync_num: u32,
    h_sync_den: u32,
    v_sync_num: u32,
    v_sync_den: u32,
    active_cx: u32,
    active_cy: u32,
    total_cx: u32,
    total_cy: u32,
    video_standard_and_divider: u32,
    scanline_ordering: u32,
    output_technology: u32,
    base_output_technology: u32,
    source_width: u32,
    source_height: u32,
    source_pixel_format: u32,
    stereo: u8,
    virtualization_flags: u8,
    reserved_66: u16,
    rotation: u32,
    effective_scaling: u32,
    scaling: u32,
    position_x: i32,
    position_y: i32,
    content_cx: u32,
    content_cy: u32,
    reserved_84: [u32; 2],
    clip_left: i32,
    clip_top: i32,
    clip_right: i32,
    clip_bottom: i32,
    clone_group_id: u32,
    source_mode_status: u32,
    target_mode_status: u32,
    clone_group_data: u64,
    wire_color_encoding: u32,
    wire_bpc: u32,
    wire_color_space: u32,
    target_usage: u32,
    target_status_extra: u32,
    virtual_refresh_num: u32,
    virtual_refresh_den: u32,
    vsync_refresh_extra_num: u32,
    vsync_refresh_extra_den: u32,
    virtual_refresh_divider: u32,
}

const _: () = {
    assert!(REQUIRED_INPUT_FLAGS == 0x8004_7000_0000_0000);
    assert!(ALLOWED_INPUT_FLAGS == 0x802C_F190_0183_0F8F);
    assert!(ALLOWED_INPUT_FLAGS2 == 0x0000_0180_0182_0B8F);
    assert!(BASE_OUTPUT_FLAGS == 0x800C_F400_0103_0B87);
    assert!((BASE_OUTPUT_FLAGS | FLAG_DESKTOP_IMAGE_CLIP) == 0x800C_F400_0183_0B87);
    assert!(size_of::<DisplayConfigPathInfoInternal>() == PATH_INFO_INTERNAL_SIZE);
    assert!(offset_of!(DisplayConfigPathInfoInternal, flags) == 0x00);
    assert!(offset_of!(DisplayConfigPathInfoInternal, flags2) == 0x08);
    assert!(offset_of!(DisplayConfigPathInfoInternal, adapter_luid) == 0x10);
    assert!(offset_of!(DisplayConfigPathInfoInternal, source_id) == 0x18);
    assert!(offset_of!(DisplayConfigPathInfoInternal, target_id) == 0x1C);
    assert!(offset_of!(DisplayConfigPathInfoInternal, pixel_rate) == 0x20);
    assert!(offset_of!(DisplayConfigPathInfoInternal, h_sync_num) == 0x28);
    assert!(offset_of!(DisplayConfigPathInfoInternal, h_sync_den) == 0x2C);
    assert!(offset_of!(DisplayConfigPathInfoInternal, v_sync_num) == 0x30);
    assert!(offset_of!(DisplayConfigPathInfoInternal, v_sync_den) == 0x34);
    assert!(offset_of!(DisplayConfigPathInfoInternal, active_cx) == 0x38);
    assert!(offset_of!(DisplayConfigPathInfoInternal, active_cy) == 0x3C);
    assert!(offset_of!(DisplayConfigPathInfoInternal, total_cx) == 0x40);
    assert!(offset_of!(DisplayConfigPathInfoInternal, total_cy) == 0x44);
    assert!(offset_of!(DisplayConfigPathInfoInternal, video_standard_and_divider) == 0x48);
    assert!(offset_of!(DisplayConfigPathInfoInternal, scanline_ordering) == 0x4C);
    assert!(offset_of!(DisplayConfigPathInfoInternal, output_technology) == 0x50);
    assert!(offset_of!(DisplayConfigPathInfoInternal, base_output_technology) == 0x54);
    assert!(offset_of!(DisplayConfigPathInfoInternal, source_width) == 0x58);
    assert!(offset_of!(DisplayConfigPathInfoInternal, source_height) == 0x5C);
    assert!(offset_of!(DisplayConfigPathInfoInternal, source_pixel_format) == 0x60);
    assert!(offset_of!(DisplayConfigPathInfoInternal, stereo) == 0x64);
    assert!(offset_of!(DisplayConfigPathInfoInternal, virtualization_flags) == 0x65);
    assert!(offset_of!(DisplayConfigPathInfoInternal, rotation) == 0x68);
    assert!(offset_of!(DisplayConfigPathInfoInternal, effective_scaling) == 0x6C);
    assert!(offset_of!(DisplayConfigPathInfoInternal, scaling) == 0x70);
    assert!(offset_of!(DisplayConfigPathInfoInternal, position_x) == 0x74);
    assert!(offset_of!(DisplayConfigPathInfoInternal, position_y) == 0x78);
    assert!(offset_of!(DisplayConfigPathInfoInternal, content_cx) == 0x7C);
    assert!(offset_of!(DisplayConfigPathInfoInternal, content_cy) == 0x80);
    assert!(offset_of!(DisplayConfigPathInfoInternal, clip_left) == 0x8C);
    assert!(offset_of!(DisplayConfigPathInfoInternal, clip_top) == 0x90);
    assert!(offset_of!(DisplayConfigPathInfoInternal, clip_right) == 0x94);
    assert!(offset_of!(DisplayConfigPathInfoInternal, clip_bottom) == 0x98);
    assert!(offset_of!(DisplayConfigPathInfoInternal, clone_group_id) == 0x9C);
    assert!(offset_of!(DisplayConfigPathInfoInternal, source_mode_status) == 0xA0);
    assert!(offset_of!(DisplayConfigPathInfoInternal, target_mode_status) == 0xA4);
    assert!(offset_of!(DisplayConfigPathInfoInternal, clone_group_data) == 0xA8);
    assert!(offset_of!(DisplayConfigPathInfoInternal, wire_color_encoding) == 0xB0);
    assert!(offset_of!(DisplayConfigPathInfoInternal, wire_bpc) == 0xB4);
    assert!(offset_of!(DisplayConfigPathInfoInternal, wire_color_space) == 0xB8);
    assert!(offset_of!(DisplayConfigPathInfoInternal, target_usage) == 0xBC);
    assert!(offset_of!(DisplayConfigPathInfoInternal, target_status_extra) == 0xC0);
    assert!(offset_of!(DisplayConfigPathInfoInternal, virtual_refresh_num) == 0xC4);
    assert!(offset_of!(DisplayConfigPathInfoInternal, virtual_refresh_den) == 0xC8);
    assert!(offset_of!(DisplayConfigPathInfoInternal, vsync_refresh_extra_num) == 0xCC);
    assert!(offset_of!(DisplayConfigPathInfoInternal, vsync_refresh_extra_den) == 0xD0);
    assert!(offset_of!(DisplayConfigPathInfoInternal, virtual_refresh_divider) == 0xD4);
};

#[inline]
fn rd_u32(buf: &[u8; PATH_INFO_INTERNAL_SIZE], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn rd_i32(buf: &[u8; PATH_INFO_INTERNAL_SIZE], off: usize) -> i32 {
    rd_u32(buf, off) as i32
}

#[inline]
fn rd_u64(buf: &[u8; PATH_INFO_INTERNAL_SIZE], off: usize) -> u64 {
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
fn wr_u32(buf: &mut [u8; PATH_INFO_INTERNAL_SIZE], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn wr_i32(buf: &mut [u8; PATH_INFO_INTERNAL_SIZE], off: usize, v: i32) {
    wr_u32(buf, off, v as u32);
}

#[inline]
fn wr_u64(buf: &mut [u8; PATH_INFO_INTERNAL_SIZE], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn rates_equal(a: (u32, u32), b: (u32, u32)) -> bool {
    a.1 != 0 && b.1 != 0 && u64::from(a.0) * u64::from(b.1) == u64::from(b.0) * u64::from(a.1)
}

unsafe fn query_device_info_u32(info_type: u32, luid: u64, target_id: u32) -> Option<u32> {
    let mut pkt = [0u8; 24];
    pkt[0..4].copy_from_slice(&info_type.to_le_bytes());
    pkt[4..8].copy_from_slice(&24u32.to_le_bytes());
    pkt[8..16].copy_from_slice(&luid.to_le_bytes());
    pkt[16..20].copy_from_slice(&target_id.to_le_bytes());
    if monitor::DisplayConfigGetDeviceInfo(pkt.as_mut_ptr()) == 0 {
        Some(u32::from_le_bytes([pkt[20], pkt[21], pkt[22], pkt[23]]))
    } else {
        None
    }
}

unsafe fn probe_and_read_u32_rw(ptr: *mut u32) -> Result<u32, NTSTATUS> {
    let addr = ptr as usize;
    if addr == 0 || !memory::guest_io_accessible(addr, 4, true) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut bytes = [0u8; 4];
    if memory::read_guest_io_bytes(ptr.cast(), &mut bytes).is_err() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(u32::from_le_bytes(bytes))
}

unsafe fn probe_writable_aligned(ptr: *mut u8, len: usize, align: usize) -> Result<(), NTSTATUS> {
    let addr = ptr as usize;
    if addr == 0 {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    if addr & (align - 1) != 0 {
        return Err(STATUS_DATATYPE_MISALIGNMENT);
    }
    if !memory::guest_io_accessible(addr, len, true) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(())
}

unsafe fn write_u32_guest(ptr: *mut u32, value: u32) -> Result<(), NTSTATUS> {
    memory::write_guest_io_bytes(ptr.cast(), &value.to_le_bytes())
        .map_err(|_| STATUS_ACCESS_VIOLATION)
}

unsafe fn functionalize_single_path(
    raw: &[u8; PATH_INFO_INTERNAL_SIZE],
) -> Result<([u8; PATH_INFO_INTERNAL_SIZE], u32), NTSTATUS> {
    let in_flags = rd_u64(raw, 0x00);
    let in_flags2 = rd_u64(raw, 0x08);

    // DrvSetDisplayConfigValidateParams (0x1e0c19..0x1e0d43) and
    // ConvertDisplayConfigPathIntoExistingPathModalityAtIdx (0x1586ec..0x15876e).
    if (in_flags & !ALLOWED_INPUT_FLAGS) != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if (in_flags2 & !ALLOWED_INPUT_FLAGS2) != 0 || (in_flags2 & in_flags) != in_flags2 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if (in_flags & REQUIRED_INPUT_FLAGS) != REQUIRED_INPUT_FLAGS {
        return Err(STATUS_INVALID_PARAMETER);
    }

    let in_luid = rd_u64(raw, 0x10);
    let in_source_id = rd_u32(raw, 0x18);
    let in_target_id = rd_u32(raw, 0x1C);
    let in_clone_group_id = rd_u32(raw, 0x9C);

    let monitors = monitor::guest_monitors(false);
    let luid = monitor::ccd_adapter_luid();

    // Adapter lookup (ConvertDisplayConfigPathIntoExistingPathModalityAtIdx 0x158672..0x15869b).
    if monitors.is_empty() || in_luid != luid {
        return Err(STATUS_INVALID_PARAMETER);
    }

    // Target lookup (DrvSetDisplayConfigValidateParams GetTargetVirtualization 0x1e0d83..0x1e0dc2).
    let Some(mon) = monitors.get(in_target_id as usize) else {
        return Err(STATUS_INVALID_PARAMETER_2);
    };

    // Guest display backend maps active source_id == target_id 1:1 (user32/monitor.rs).
    if in_source_id != in_target_id {
        return Err(STATUS_INVALID_PARAMETER);
    }

    let disable_virt = query_device_info_u32(
        DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION,
        luid,
        in_target_id,
    )
    .ok_or(STATUS_NOT_SUPPORTED)?
        != 0;
    let virt_flags: u8 = if disable_virt { 0 } else { 1 };
    let base_tech = query_device_info_u32(
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_BASE_TYPE,
        luid,
        in_target_id,
    )
    .ok_or(STATUS_NOT_SUPPORTED)?;

    // Virtualization byte check when bit 51 is supplied (0x1e0dc7..0x1e0e73 & 0x158865..0x158874).
    if (in_flags & FLAG_VIRTUALIZATION) != 0 && raw[0x65] != virt_flags {
        return Err(STATUS_INVALID_PARAMETER);
    }

    // Single active path origin check (0x1e0e78..0x1e0ea8 & 0x1e1481): if bit 11 is set on the
    // sole active path, its desktop position must be (0, 0).
    if (in_flags & FLAG_POSITION) != 0 {
        let px = rd_i32(raw, 0x74);
        let py = rd_i32(raw, 0x78);
        if px != 0 || py != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
    }

    // Bit 8 (SOURCE_MODE) is mutually exclusive with bits 39/40 (0x1e105f..0x1e10be).
    if (in_flags & FLAG_SOURCE_MODE) != 0
        && (in_flags & (FLAG_PIXEL_FORMAT_ONLY | FLAG_STEREO_ONLY)) != 0
    {
        return Err(STATUS_INVALID_PARAMETER_4);
    }

    // Scanline ordering check when bit 2 is set (0x1e10d5..0x1e114b).
    if (in_flags & FLAG_TARGET_SCANLINE) != 0 {
        let scanline = rd_u32(raw, 0x4C);
        if !matches!(scanline, 1..=3) {
            return Err(STATUS_INVALID_PARAMETER_4);
        }
        if scanline != DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE {
            return Err(STATUS_NOT_SUPPORTED);
        }
    }

    // Target vSyncFreq non-zero check when bit 1 is set (0x1e114b..0x1e11d6).
    if (in_flags & FLAG_TARGET_VSYNC) != 0 {
        let num = rd_u32(raw, 0x30);
        let den = rd_u32(raw, 0x34);
        if num == 0 || den == 0 {
            return Err(STATUS_INVALID_PARAMETER_4);
        }
    }

    // Virtual refresh rate + divider non-zero check when bit 24 is set (0x1e11d6..0x1e12c7).
    if (in_flags & FLAG_VIRTUAL_REFRESH) != 0 {
        let vnum = rd_u32(raw, 0xC4);
        let vden = rd_u32(raw, 0xC8);
        let vdiv = rd_u32(raw, 0xD4);
        if vnum == 0 || vden == 0 || vdiv == 0 {
            return Err(STATUS_INVALID_PARAMETER_4);
        }
    }

    // Desktop image clip validation when bit 23 is set and bit 36 is clear (0x1e12c7..0x1e147c).
    let mut custom_clip: Option<[i32; 4]> = None;
    if (in_flags & FLAG_DESKTOP_IMAGE_CLIP) != 0 && (in_flags & FLAG_SKIP_CLIP_VALIDATE) == 0 {
        if disable_virt || (in_flags & FLAG_SOURCE_MODE) == 0 {
            return Err(STATUS_INVALID_PARAMETER_2);
        }
        let sw = rd_u32(raw, 0x58);
        let sh = rd_u32(raw, 0x5C);
        let left = rd_i32(raw, 0x8C);
        let top = rd_i32(raw, 0x90);
        let right = rd_i32(raw, 0x94);
        let bottom = rd_i32(raw, 0x98);
        if top >= bottom || left >= right {
            return Err(STATUS_INVALID_PARAMETER_4);
        }
        if left < 0 || top < 0 || (right as u32) > sw || (bottom as u32) > sh {
            return Err(STATUS_INVALID_PARAMETER_4);
        }
        custom_clip = Some([left, top, right, bottom]);
    }

    // Live active guest display geometry & timing (matching QueryDisplayConfig in monitor.rs).
    let mon_w = mon.rect.width().max(1) as u32;
    let mon_h = mon.rect.height().max(1) as u32;
    let (rnum, rden) = mon.refresh_rational();
    let hz = mon.refresh_hz.max(1);
    let mon_pixel_rate = u64::from(mon_w) * u64::from(mon_h) * u64::from(hz);
    let mon_hsync_num = mon_h.saturating_mul(hz);

    // Validate supplied target active/total size (bit 0) and extended signal fields (bit 7).
    if (in_flags & FLAG_TARGET_ACTIVE_TOTAL) != 0 {
        let acx = rd_u32(raw, 0x38);
        let acy = rd_u32(raw, 0x3C);
        let tcx = rd_u32(raw, 0x40);
        let tcy = rd_u32(raw, 0x44);
        if acx == 0 || acy == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if (tcx != 0 && tcx < acx) || (tcy != 0 && tcy < acy) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if acx != mon_w || acy != mon_h {
            return Err(STATUS_NOT_SUPPORTED);
        }
    }
    if (in_flags & FLAG_TARGET_VSYNC) != 0 {
        let num = rd_u32(raw, 0x30);
        let den = rd_u32(raw, 0x34);
        let div = ((rd_u32(raw, 0x48) >> 16) & 0x3F).max(1);
        let eff_den = den.saturating_mul(div);
        if !rates_equal((num, eff_den), (rnum, rden)) {
            return Err(STATUS_NOT_SUPPORTED);
        }
    }
    if (in_flags & FLAG_TARGET_SIGNAL_EXT) != 0 {
        let hnum = rd_u32(raw, 0x28);
        let hden = rd_u32(raw, 0x2C);
        if hnum != 0 && hden == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
    }
    if (in_flags & FLAG_VIRTUAL_REFRESH) != 0 {
        let vnum = rd_u32(raw, 0xC4);
        let vden = rd_u32(raw, 0xC8);
        let vdiv = rd_u32(raw, 0xD4);
        if !rates_equal((vnum, vden), (rnum, rden)) || vdiv != 1 {
            return Err(STATUS_NOT_SUPPORTED);
        }
    }

    // Validate supplied source mode (bit 8) and pixel-format/stereo overrides (bits 39, 40).
    if (in_flags & FLAG_SOURCE_MODE) != 0 {
        let sw = rd_u32(raw, 0x58);
        let sh = rd_u32(raw, 0x5C);
        let fmt = rd_u32(raw, 0x60);
        let stereo = raw[0x64];
        if sw == 0 || sh == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if fmt != D3DDDIFMT_A8R8G8B8 {
            return Err(
                if matches!(fmt, D3DDDIFMT_P8 | D3DDDIFMT_R5G6B5 | D3DDDIFMT_R8G8B8) {
                    STATUS_NOT_SUPPORTED
                } else {
                    STATUS_INVALID_PARAMETER
                },
            );
        }
        if stereo != 0 || sw != mon_w || sh != mon_h {
            return Err(STATUS_NOT_SUPPORTED);
        }
    }
    if (in_flags & FLAG_PIXEL_FORMAT_ONLY) != 0 {
        let fmt = rd_u32(raw, 0x60);
        if fmt != D3DDDIFMT_A8R8G8B8 {
            return Err(
                if matches!(fmt, D3DDDIFMT_P8 | D3DDDIFMT_R5G6B5 | D3DDDIFMT_R8G8B8) {
                    STATUS_NOT_SUPPORTED
                } else {
                    STATUS_INVALID_PARAMETER
                },
            );
        }
    }
    if (in_flags & FLAG_STEREO_ONLY) != 0 && raw[0x64] != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }

    // Validate supplied content size (bit 17).
    if (in_flags & FLAG_CONTENT_SIZE) != 0 {
        let cx = rd_u32(raw, 0x7C);
        let cy = rd_u32(raw, 0x80);
        if (cx == 0 || cy == 0) && (in_flags2 & FLAG_CONTENT_SIZE) != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if cx != 0 && cy != 0 && (cx != mon_w || cy != mon_h) {
            return Err(STATUS_NOT_SUPPORTED);
        }
    }

    // Validate supplied rotation (bit 9): identity only on guest display.
    if (in_flags & FLAG_ROTATION) != 0 {
        let rot = rd_u32(raw, 0x68);
        match rot {
            DISPLAYCONFIG_ROTATION_IDENTITY => {}
            2..=4 => return Err(STATUS_NOT_SUPPORTED),
            _ => return Err(STATUS_INVALID_PARAMETER),
        }
    }

    // Validate supplied scaling (bit 16): win32kbase 0x158df0 -> dxgkrnl 0x377e70.
    if (in_flags & FLAG_SCALING) != 0 {
        let scaling = rd_u32(raw, 0x70);
        match scaling {
            DISPLAYCONFIG_SCALING_IDENTITY | DISPLAYCONFIG_SCALING_PREFERRED => {}
            2..=5 => return Err(STATUS_NOT_SUPPORTED),
            _ => return Err(STATUS_INVALID_PARAMETER),
        }
    }

    // Validate supplied wire format (bit 3): win32kbase 0x1590d8.
    let mut wire_out: Option<(u32, u32, u32)> = None;
    if (in_flags & FLAG_WIRE_FORMAT) != 0 {
        let encoding = rd_u32(raw, 0xB0);
        let bpc = rd_u32(raw, 0xB4);
        let color_space = rd_u32(raw, 0xB8);
        if !matches!(bpc, 6 | 8 | 10 | 12 | 14 | 16) || encoding > 4 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if encoding != DISPLAYCONFIG_COLOR_ENCODING_RGB || bpc != 8 {
            return Err(STATUS_NOT_SUPPORTED);
        }
        wire_out = Some((encoding, bpc, color_space));
    }

    // Reverse conversion encoding proven from dxgkrnl 0x2ae79c..0x2aebf6 + 0x2afa50.
    // dxgkrnl 0x2ae79c clears just the two flag words. Bytes for
    // unrequested optional fields survive the in-place conversion.
    let mut out = *raw;
    let mut out_flags = BASE_OUTPUT_FLAGS | (in_flags & REVERSE_PASSTHROUGH_FLAGS);
    if !disable_virt {
        out_flags |= FLAG_DESKTOP_IMAGE_CLIP;
    }
    if wire_out.is_some() {
        out_flags |= FLAG_WIRE_FORMAT;
    }

    wr_u64(&mut out, 0x00, out_flags);
    wr_u64(&mut out, 0x08, 0); // dxgkrnl 0x2ae850: always zeroes flags2
    wr_u64(&mut out, 0x10, luid);
    wr_u32(&mut out, 0x18, in_source_id);
    wr_u32(&mut out, 0x1C, in_target_id);

    // DISPLAYCONFIG_VIDEO_SIGNAL_INFO @ +0x20..+0x50 (dxgkrnl 0x2afa50).
    wr_u64(&mut out, 0x20, mon_pixel_rate);
    wr_u32(&mut out, 0x28, mon_hsync_num);
    wr_u32(&mut out, 0x2C, 1);
    wr_u32(&mut out, 0x30, rnum);
    wr_u32(&mut out, 0x34, rden);
    wr_u32(&mut out, 0x38, mon_w);
    wr_u32(&mut out, 0x3C, mon_h);
    wr_u32(&mut out, 0x40, mon_w);
    wr_u32(&mut out, 0x44, mon_h);
    wr_u32(&mut out, 0x48, D3DKMDT_VSS_OTHER);
    wr_u32(&mut out, 0x4C, DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE);

    // Target output technology + base output technology + usage (dxgkrnl 0x2ae905..0x2ae920).
    wr_u32(
        &mut out,
        0x50,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL,
    );
    wr_u32(&mut out, 0x54, base_tech);
    wr_u32(&mut out, 0xBC, 0); // D3DKMT_DISPLAY_TARGET_USAGE_STANDARD

    // Source mode (dxgkrnl 0x2aeb04..0x2aeb29).
    wr_u32(&mut out, 0x58, mon_w);
    wr_u32(&mut out, 0x5C, mon_h);
    wr_u32(&mut out, 0x60, D3DDDIFMT_A8R8G8B8);
    out[0x64] = 0; // stereo = FALSE
    out[0x65] = virt_flags;

    // Rotation & scaling (dxgkrnl 0x2aea17..0x2aea5b, 0x2aebf8..0x2aec0a).
    wr_u32(&mut out, 0x68, DISPLAYCONFIG_ROTATION_IDENTITY);
    wr_u32(&mut out, 0x6C, DISPLAYCONFIG_SCALING_IDENTITY);
    wr_u32(&mut out, 0x70, DISPLAYCONFIG_SCALING_IDENTITY);

    // Position & content size (dxgkrnl 0x2aea69..0x2aea76, 0x2aeae5..0x2aeaed).
    wr_i32(&mut out, 0x74, 0);
    wr_i32(&mut out, 0x78, 0);
    wr_u32(&mut out, 0x7C, mon_w);
    wr_u32(&mut out, 0x80, mon_h);

    // Desktop image clip (dxgkrnl 0x2aeb37..0x2aeb47, 0x2af212).
    if !disable_virt {
        let clip = custom_clip.unwrap_or([0, 0, mon_w as i32, mon_h as i32]);
        wr_i32(&mut out, 0x8C, clip[0]);
        wr_i32(&mut out, 0x90, clip[1]);
        wr_i32(&mut out, 0x94, clip[2]);
        wr_i32(&mut out, 0x98, clip[3]);
    }

    // Clone group ID preserved under bit 50 (dxgkrnl 0x2ae936..0x2ae94b).
    wr_u32(&mut out, 0x9C, in_clone_group_id);
    wr_u32(&mut out, 0xA0, 0);
    wr_u32(&mut out, 0xA4, 0);

    // Optional wire format (dxgkrnl 0x2aeb56..0x2aeb8b).
    if let Some((enc, bpc, cs)) = wire_out {
        wr_u32(&mut out, 0xB0, enc);
        wr_u32(&mut out, 0xB4, bpc);
        wr_u32(&mut out, 0xB8, cs);
    }

    // Virtual refresh rate & divider (dxgkrnl 0x2ae9b1..0x2ae9d5).
    wr_u32(&mut out, 0xC4, rnum);
    wr_u32(&mut out, 0xC8, rden);
    wr_u32(&mut out, 0xD4, 1);

    // Topology ID from dxgkrnl 0x33a05c: primary display alone -> INTERNAL (1), secondary -> EXTERNAL (8).
    let topo_id = if base_tech == 0x8000_0000 {
        DISPLAYCONFIG_TOPOLOGY_INTERNAL
    } else {
        DISPLAYCONFIG_TOPOLOGY_EXTERNAL
    };
    Ok((out, topo_id))
}

/// `win32u!NtUserFunctionalizeDisplayConfig` (`win32kbase.sys` RVA `0xccf0`).
pub unsafe extern "win64" fn NtUserFunctionalizeDisplayConfig(
    flags: u32,
    num_paths: *mut u32,
    paths: *mut u8,
    state_token: *const u8,
    broker_handle: HANDLE,
    out_topology_id: *mut u32,
) -> NTSTATUS {
    // 1. Probe & read *num_paths (win32kbase 0xcd69..0xcd90).
    let count = match probe_and_read_u32_rw(num_paths) {
        Ok(n) => n,
        Err(st) => return st,
    };
    if count == 0 || count > MAX_PATH_COUNT {
        return STATUS_INVALID_PARAMETER;
    }

    // 2. Probe paths array for write with 4-byte alignment (win32kbase 0xcd96..0xcdc5).
    let total_bytes = (count as usize) * PATH_INFO_INTERNAL_SIZE;
    if let Err(st) = probe_writable_aligned(paths, total_bytes, 4) {
        return st;
    }

    // 3. Copy in and verify every input path has bit 63 (FLAG_ACTIVE) set (0xcdf1..0xcf7c).
    let mut copied = vec![0u8; total_bytes];
    if memory::read_guest_io_bytes(paths.cast_const(), &mut copied).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    for i in 0..count as usize {
        let base = i * PATH_INFO_INTERNAL_SIZE;
        let entry_flags = u64::from_le_bytes([
            copied[base],
            copied[base + 1],
            copied[base + 2],
            copied[base + 3],
            copied[base + 4],
            copied[base + 5],
            copied[base + 6],
            copied[base + 7],
        ]);
        if (entry_flags & FLAG_ACTIVE) == 0 {
            return STATUS_INVALID_PARAMETER;
        }
    }

    // 4. Validate & probe required out_topology_id (0xce63..0xce86).
    if out_topology_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if let Err(st) = probe_writable_aligned(out_topology_id.cast(), 4, 4) {
        return st;
    }

    // 5. Probe optional state_token (0xce8b..0xcfe2); non-null tokens are outside scope.
    if !state_token.is_null() {
        let tok_addr = state_token as usize;
        if tok_addr & 3 != 0 {
            return STATUS_DATATYPE_MISALIGNMENT;
        }
        let mut tok_buf = [0u8; STATE_TOKEN_SIZE];
        if !memory::guest_io_accessible(tok_addr, STATE_TOKEN_SIZE, false)
            || memory::read_guest_io_bytes(state_token, &mut tok_buf).is_err()
        {
            return STATUS_ACCESS_VIOLATION;
        }
        return STATUS_NOT_SUPPORTED;
    }

    // 6. DrvFunctionalizeDisplayConfig (0xc964..0xcce3) + copy-out (0xd0e1..0xd11d).
    // On DrvFunctionalizeDisplayConfig failure, retail copies back unchanged paths/count
    // and writes local_topology (0xFFFF_FFFF) to *out_topology_id.
    if (flags & !0x7) != 0 || ((flags & 1) == 0 && (flags & 2) != 0) {
        let _ = write_u32_guest(out_topology_id, DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32);
        return STATUS_INVALID_PARAMETER;
    }
    if flags != 0 || !broker_handle.is_null() || count != 1 {
        let _ = write_u32_guest(out_topology_id, DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32);
        return STATUS_NOT_SUPPORTED;
    }

    let mut single = [0u8; PATH_INFO_INTERNAL_SIZE];
    single.copy_from_slice(&copied[..PATH_INFO_INTERNAL_SIZE]);
    let (out_entry, topo_id) = match functionalize_single_path(&single) {
        Ok(res) => res,
        Err(st) => {
            let _ = write_u32_guest(out_topology_id, DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32);
            return st;
        }
    };

    if memory::write_guest_io_bytes(paths, &out_entry).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if let Err(st) = write_u32_guest(num_paths, 1) {
        return st;
    }
    if let Err(st) = write_u32_guest(out_topology_id, topo_id) {
        return st;
    }
    STATUS_SUCCESS
}

/// `user32!#2620` (`FunctionalizeDisplayConfig`, `user32.dll` RVA `0x65ad0`).
/// Thin 6-arg wrapper invoking `NtUserFunctionalizeDisplayConfig` and tail-jumping
/// to `ntdll!RtlNtStatusToDosError`.
pub(crate) unsafe extern "win64" fn functionalize_display_config(
    flags: u32,
    num_paths: *mut u32,
    paths: *mut u8,
    state_token: *const u8,
    broker_handle: HANDLE,
    out_topology_id: *mut u32,
) -> u32 {
    let status = NtUserFunctionalizeDisplayConfig(
        flags,
        num_paths,
        paths,
        state_token,
        broker_handle,
        out_topology_id,
    );
    crate::ntdll::RtlNtStatusToDosError(status)
}

mod config2;
pub(crate) use config2::{query_config2, set_config2};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::err;
    use std::ptr::{null, null_mut};

    const QDC_ONLY_ACTIVE_PATHS: u32 = 2;
    const QDC_VIRTUAL_MODE_AWARE: u32 = 0x10;
    const DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION: u32 = 8;

    unsafe fn query_primary_display() -> (u64, u32, u32, [u8; 72], [u8; 64], [u8; 64], [u8; 64]) {
        let mut np = 0u32;
        let mut nm = 0u32;
        let qflags = QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE;
        assert_eq!(
            monitor::GetDisplayConfigBufferSizes(qflags, &mut np, &mut nm),
            0
        );
        assert!(np >= 1 && nm >= 3);
        let mut pbuf = vec![0u8; np as usize * 72];
        let mut mbuf = vec![0u8; nm as usize * 64];
        assert_eq!(
            monitor::QueryDisplayConfig(
                qflags,
                &mut np,
                pbuf.as_mut_ptr(),
                &mut nm,
                mbuf.as_mut_ptr(),
                null_mut(),
            ),
            0
        );
        let mut path = [0u8; 72];
        path.copy_from_slice(&pbuf[0..72]);
        let mut src_mode = [0u8; 64];
        src_mode.copy_from_slice(&mbuf[0..64]);
        let mut tgt_mode = [0u8; 64];
        tgt_mode.copy_from_slice(&mbuf[64..128]);
        let mut desk_mode = [0u8; 64];
        desk_mode.copy_from_slice(&mbuf[128..192]);
        let luid = u64::from_le_bytes(path[0..8].try_into().unwrap());
        let src_id = u32::from_le_bytes(path[8..12].try_into().unwrap());
        let tgt_id = u32::from_le_bytes(path[28..32].try_into().unwrap());
        (luid, src_id, tgt_id, path, src_mode, tgt_mode, desk_mode)
    }

    #[repr(C, align(8))]
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct AlignedPath([u8; PATH_INFO_INTERNAL_SIZE]);

    #[repr(C, align(8))]
    struct AlignedTwoPaths([u8; PATH_INFO_INTERNAL_SIZE * 2]);

    #[repr(C, align(8))]
    struct AlignedScratch([u8; PATH_INFO_INTERNAL_SIZE + 8]);

    #[repr(C, align(8))]
    struct AlignedTokenScratch([u8; STATE_TOKEN_SIZE + 8]);

    fn minimal_entry(luid: u64, src_id: u32, tgt_id: u32, clone_group: u32) -> AlignedPath {
        let mut buf = [0u8; PATH_INFO_INTERNAL_SIZE];
        wr_u64(&mut buf, 0x00, REQUIRED_INPUT_FLAGS);
        wr_u64(&mut buf, 0x10, luid);
        wr_u32(&mut buf, 0x18, src_id);
        wr_u32(&mut buf, 0x1C, tgt_id);
        wr_u32(&mut buf, 0x9C, clone_group);
        AlignedPath(buf)
    }

    #[test]
    fn functionalize_fills_missing_fields_and_matches_query_display_config() {
        unsafe {
            let (luid, src_id, tgt_id, qpath, qsrc, qtgt, qdesk) = query_primary_display();
            let clone_group = 0xFE51_0000u32;
            let mut entry = minimal_entry(luid, src_id, tgt_id, clone_group);
            let mut count = 1u32;
            let mut topo = 0xDEAD_BEEFu32;

            crate::teb::set_last_error(0x1234);
            let st = NtUserFunctionalizeDisplayConfig(
                0,
                &mut count,
                entry.0.as_mut_ptr(),
                null(),
                null_mut(),
                &mut topo,
            );
            assert_eq!(st, STATUS_SUCCESS);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(count, 1);
            assert_eq!(
                topo,
                if rd_u32(&entry.0, 0x54) == 0x8000_0000 {
                    1
                } else {
                    8
                }
            );

            // Exact reverse-conversion output flags & zeroed flags2.
            assert_eq!(
                rd_u64(&entry.0, 0x00),
                BASE_OUTPUT_FLAGS | FLAG_DESKTOP_IMAGE_CLIP
            );
            assert_eq!(rd_u64(&entry.0, 0x08), 0);
            assert_eq!(rd_u64(&entry.0, 0x10), luid);
            assert_eq!(rd_u32(&entry.0, 0x18), src_id);
            assert_eq!(rd_u32(&entry.0, 0x1C), tgt_id);
            assert_eq!(rd_u32(&entry.0, 0x9C), clone_group);

            // Target video signal info (+0x20..+0x50) matches QueryDisplayConfig target mode (+0x10..+0x40).
            assert_eq!(&entry.0[0x20..0x50], &qtgt[0x10..0x40]);

            // Output technology matches QueryDisplayConfig path targetInfo.outputTechnology (+0x24).
            let q_tech = u32::from_le_bytes(qpath[0x24..0x28].try_into().unwrap());
            assert_eq!(rd_u32(&entry.0, 0x50), q_tech);

            // Source mode matches QueryDisplayConfig source mode (+0x10/+0x14) with D3DDDIFMT_A8R8G8B8 (21).
            let qw = u32::from_le_bytes(qsrc[0x10..0x14].try_into().unwrap());
            let qh = u32::from_le_bytes(qsrc[0x14..0x18].try_into().unwrap());
            assert_eq!(rd_u32(&entry.0, 0x58), qw);
            assert_eq!(rd_u32(&entry.0, 0x5C), qh);
            assert_eq!(rd_u32(&entry.0, 0x60), D3DDDIFMT_A8R8G8B8);
            assert_eq!(entry.0[0x64], 0);
            assert_eq!(entry.0[0x65], 1);

            // Rotation, scaling, position, content size, clip rect, virtual refresh.
            assert_eq!(rd_u32(&entry.0, 0x68), DISPLAYCONFIG_ROTATION_IDENTITY);
            assert_eq!(rd_u32(&entry.0, 0x6C), DISPLAYCONFIG_SCALING_IDENTITY);
            assert_eq!(rd_u32(&entry.0, 0x70), DISPLAYCONFIG_SCALING_IDENTITY);
            assert_eq!(rd_i32(&entry.0, 0x74), 0);
            assert_eq!(rd_i32(&entry.0, 0x78), 0);
            assert_eq!(rd_u32(&entry.0, 0x7C), qw);
            assert_eq!(rd_u32(&entry.0, 0x80), qh);
            assert_eq!(&entry.0[0x8C..0x9C], &qdesk[0x28..0x38]);
            assert_eq!(&entry.0[0xC4..0xCC], &qpath[0x30..0x38]);
            assert_eq!(rd_u32(&entry.0, 0xD4), 1);

            // Ordinal #2620 wrapper returns Win32 ERROR_SUCCESS (0).
            let mut entry2 = minimal_entry(luid, src_id, tgt_id, clone_group);
            let mut count2 = 1u32;
            let mut topo2 = 0u32;
            assert_eq!(
                functionalize_display_config(
                    0,
                    &mut count2,
                    entry2.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo2,
                ),
                0
            );
            assert_eq!(entry2, entry);
            assert_eq!(topo2, topo);
        }
    }

    #[test]
    fn functionalize_preserves_optional_flags_and_tracks_virtual_resolution_toggle() {
        unsafe {
            let (luid, src_id, tgt_id, _, qsrc, _, _) = query_primary_display();
            let qw = u32::from_le_bytes(qsrc[0x10..0x14].try_into().unwrap());
            let qh = u32::from_le_bytes(qsrc[0x14..0x18].try_into().unwrap());

            // Valid optional flags: wire format (RGB 8bpc), SOURCE_META, CONTENT_OVERRIDE (cleared),
            // custom clip rect, scaling=PREFERRED, flags2 subset (zeroed on output).
            let mut entry = minimal_entry(luid, src_id, tgt_id, 7);
            let in_flags = REQUIRED_INPUT_FLAGS
                | FLAG_SOURCE_MODE
                | FLAG_DESKTOP_IMAGE_CLIP
                | FLAG_WIRE_FORMAT
                | FLAG_SOURCE_META
                | FLAG_SCALING
                | FLAG_CONTENT_OVERRIDE
                | FLAG_VIRTUALIZATION;
            wr_u64(&mut entry.0, 0x00, in_flags);
            wr_u64(&mut entry.0, 0x08, FLAG_SOURCE_MODE | FLAG_WIRE_FORMAT);
            wr_u32(&mut entry.0, 0x58, qw);
            wr_u32(&mut entry.0, 0x5C, qh);
            wr_u32(&mut entry.0, 0x60, D3DDDIFMT_A8R8G8B8);
            entry.0[0x65] = 1;
            wr_u32(&mut entry.0, 0x70, DISPLAYCONFIG_SCALING_PREFERRED);
            wr_i32(&mut entry.0, 0x8C, 0);
            wr_i32(&mut entry.0, 0x90, 0);
            wr_i32(&mut entry.0, 0x94, (qw / 2).max(1) as i32);
            wr_i32(&mut entry.0, 0x98, (qh / 2).max(1) as i32);
            wr_u32(&mut entry.0, 0xB0, DISPLAYCONFIG_COLOR_ENCODING_RGB);
            wr_u32(&mut entry.0, 0xB4, 8);
            wr_u32(&mut entry.0, 0xB8, 4);

            let mut count = 1u32;
            let mut topo = 0u32;
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                rd_u64(&entry.0, 0x00),
                BASE_OUTPUT_FLAGS | FLAG_DESKTOP_IMAGE_CLIP | FLAG_WIRE_FORMAT | FLAG_SOURCE_META
            );
            assert_eq!(rd_u64(&entry.0, 0x08), 0);
            assert_eq!(rd_i32(&entry.0, 0x94), (qw / 2).max(1) as i32);
            assert_eq!(rd_i32(&entry.0, 0x98), (qh / 2).max(1) as i32);
            assert_eq!(rd_u32(&entry.0, 0xB0), DISPLAYCONFIG_COLOR_ENCODING_RGB);
            assert_eq!(rd_u32(&entry.0, 0xB4), 8);
            assert_eq!(rd_u32(&entry.0, 0xB8), 4);

            // Bits 39/40 (PIXEL_FORMAT_ONLY / STEREO_ONLY) fold into FLAG_SOURCE_MODE on output.
            let mut pf_entry = minimal_entry(luid, src_id, tgt_id, 8);
            wr_u64(
                &mut pf_entry.0,
                0x00,
                REQUIRED_INPUT_FLAGS | FLAG_PIXEL_FORMAT_ONLY | FLAG_STEREO_ONLY,
            );
            wr_u32(&mut pf_entry.0, 0x60, D3DDDIFMT_A8R8G8B8);
            pf_entry.0[0x64] = 0;
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    pf_entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                rd_u64(&pf_entry.0, 0x00),
                BASE_OUTPUT_FLAGS | FLAG_DESKTOP_IMAGE_CLIP
            );

            // Disable virtual resolution via DisplayConfigSetDeviceInfo and verify virt_flags=0
            // drops FLAG_DESKTOP_IMAGE_CLIP and rejects explicit clip.
            let mut set_pkt = [
                DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION,
                24u32,
                luid as u32,
                (luid >> 32) as u32,
                tgt_id,
                1u32,
            ];
            assert_eq!(monitor::DisplayConfigSetDeviceInfo(set_pkt.as_ptr()), 0);

            let mut disabled_entry = minimal_entry(luid, src_id, tgt_id, 9);
            let mut cnt = 1u32;
            let mut t = 0u32;
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut cnt,
                    disabled_entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut t,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(rd_u64(&disabled_entry.0, 0x00), BASE_OUTPUT_FLAGS);
            assert_eq!(disabled_entry.0[0x65], 0);
            assert_eq!(&disabled_entry.0[0x8C..0x9C], &[0u8; 16]);

            // Explicit clip while virtual resolution disabled -> STATUS_INVALID_PARAMETER_2.
            let mut clip_err = minimal_entry(luid, src_id, tgt_id, 9);
            wr_u64(
                &mut clip_err.0,
                0x00,
                REQUIRED_INPUT_FLAGS | FLAG_SOURCE_MODE | FLAG_DESKTOP_IMAGE_CLIP,
            );
            wr_u32(&mut clip_err.0, 0x58, qw);
            wr_u32(&mut clip_err.0, 0x5C, qh);
            wr_u32(&mut clip_err.0, 0x60, D3DDDIFMT_A8R8G8B8);
            wr_i32(&mut clip_err.0, 0x94, qw as i32);
            wr_i32(&mut clip_err.0, 0x98, qh as i32);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut cnt,
                    clip_err.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut t,
                ),
                STATUS_INVALID_PARAMETER_2
            );

            // Restore virtual resolution to default enabled state.
            set_pkt[5] = 0u32;
            assert_eq!(monitor::DisplayConfigSetDeviceInfo(set_pkt.as_ptr()), 0);
        }
    }

    #[test]
    fn functionalize_negative_validation_and_ord2620_error_mapping() {
        unsafe {
            let (luid, src_id, tgt_id, _, qsrc, _, _) = query_primary_display();
            let qw = u32::from_le_bytes(qsrc[0x10..0x14].try_into().unwrap());
            let qh = u32::from_le_bytes(qsrc[0x14..0x18].try_into().unwrap());
            let mut entry = minimal_entry(luid, src_id, tgt_id, 0);
            let mut count = 1u32;
            let mut topo = 0x55AA_55AAu32;

            // Null pointers & count bounds.
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    null_mut(),
                    entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                functionalize_display_config(
                    0,
                    null_mut(),
                    entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                err::ERROR_NOACCESS
            );
            let mut zero = 0u32;
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut zero,
                    entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );
            let mut over = MAX_PATH_COUNT + 1;
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut over,
                    entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    null_mut()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(topo, 0x55AA_55AA);

            // Alignment checks (4-byte aligned paths, out_topology_id, state_token).
            let mut unaligned = AlignedScratch([0u8; PATH_INFO_INTERNAL_SIZE + 8]);
            unaligned.0[1..1 + PATH_INFO_INTERNAL_SIZE].copy_from_slice(&entry.0);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    unaligned.0.as_mut_ptr().add(1),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_DATATYPE_MISALIGNMENT
            );
            let tok_buf = AlignedTokenScratch([0u8; STATE_TOKEN_SIZE + 8]);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    entry.0.as_mut_ptr(),
                    tok_buf.0.as_ptr().add(1),
                    null_mut(),
                    &mut topo
                ),
                STATUS_DATATYPE_MISALIGNMENT
            );

            // Scope limits: non-null token, non-null broker, flags!=0, count>1.
            let tok_aligned = [0u32; STATE_TOKEN_SIZE / 4];
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    entry.0.as_mut_ptr(),
                    tok_aligned.as_ptr().cast(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                functionalize_display_config(
                    0,
                    &mut count,
                    entry.0.as_mut_ptr(),
                    null(),
                    1usize as HANDLE,
                    &mut topo
                ),
                err::ERROR_NOT_SUPPORTED
            );
            assert_eq!(topo, DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    1,
                    &mut count,
                    entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    2,
                    &mut count,
                    entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    8,
                    &mut count,
                    entry.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );

            let mut two = AlignedTwoPaths([0u8; PATH_INFO_INTERNAL_SIZE * 2]);
            two.0[0..PATH_INFO_INTERNAL_SIZE].copy_from_slice(&entry.0);
            two.0[PATH_INFO_INTERNAL_SIZE..].copy_from_slice(&entry.0);
            let mut c2 = 2u32;
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut c2,
                    two.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_NOT_SUPPORTED
            );

            // Inactive path (missing bit 63) and disallowed / missing required bits.
            let mut inactive = entry;
            wr_u64(&mut inactive.0, 0x00, REQUIRED_INPUT_FLAGS & !FLAG_ACTIVE);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    inactive.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );

            let mut bad_mask = entry;
            wr_u64(&mut bad_mask.0, 0x00, REQUIRED_INPUT_FLAGS | (1u64 << 62));
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    bad_mask.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );

            let mut bad_f2 = entry;
            wr_u64(&mut bad_f2.0, 0x08, FLAG_SOURCE_MODE); // not set in flags
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    bad_f2.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );

            // Bad LUID, target, source, position, conflict bits, clip, wire format.
            let mut bad_luid = minimal_entry(luid ^ 0xFF, src_id, tgt_id, 0);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    bad_luid.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );
            let mut bad_tgt = minimal_entry(luid, src_id, 999, 0);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    bad_tgt.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER_2
            );
            let mut bad_pos = entry;
            wr_u64(&mut bad_pos.0, 0x00, REQUIRED_INPUT_FLAGS | FLAG_POSITION);
            wr_i32(&mut bad_pos.0, 0x74, 16);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    bad_pos.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );
            let mut conflict = entry;
            wr_u64(
                &mut conflict.0,
                0x00,
                REQUIRED_INPUT_FLAGS | FLAG_SOURCE_MODE | FLAG_PIXEL_FORMAT_ONLY,
            );
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    conflict.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER_4
            );
            let mut bad_clip = entry;
            wr_u64(
                &mut bad_clip.0,
                0x00,
                REQUIRED_INPUT_FLAGS | FLAG_SOURCE_MODE | FLAG_DESKTOP_IMAGE_CLIP,
            );
            wr_u32(&mut bad_clip.0, 0x58, qw);
            wr_u32(&mut bad_clip.0, 0x5C, qh);
            wr_u32(&mut bad_clip.0, 0x60, D3DDDIFMT_A8R8G8B8);
            wr_i32(&mut bad_clip.0, 0x8C, 10);
            wr_i32(&mut bad_clip.0, 0x94, 5);
            wr_i32(&mut bad_clip.0, 0x98, 10);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    bad_clip.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER_4
            );
            let mut bad_wire = entry;
            wr_u64(
                &mut bad_wire.0,
                0x00,
                REQUIRED_INPUT_FLAGS | FLAG_WIRE_FORMAT,
            );
            wr_u32(&mut bad_wire.0, 0xB4, 7);
            assert_eq!(
                NtUserFunctionalizeDisplayConfig(
                    0,
                    &mut count,
                    bad_wire.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                STATUS_INVALID_PARAMETER
            );
            let mut hdr_wire = entry;
            wr_u64(
                &mut hdr_wire.0,
                0x00,
                REQUIRED_INPUT_FLAGS | FLAG_WIRE_FORMAT,
            );
            wr_u32(&mut hdr_wire.0, 0xB0, 0);
            wr_u32(&mut hdr_wire.0, 0xB4, 10);
            assert_eq!(
                functionalize_display_config(
                    0,
                    &mut count,
                    hdr_wire.0.as_mut_ptr(),
                    null(),
                    null_mut(),
                    &mut topo
                ),
                err::ERROR_NOT_SUPPORTED
            );
        }
    }
}
