//! Guest-local Win64 CCD private-path query/set implementation:
//! - `user32!#2619` (`QueryDisplayConfig2`, unnamed ordinal export, RVA `0x5ef60`)
//! - `user32!#2618` (`SetDisplayConfig2`, unnamed ordinal export, RVA `0x6e690`)
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB analysis)
//! Verified against retail Windows 11 `10.0.26100.863` x64:
//! - `user32.dll` (10.0.26100.712, matching `user32.pdb`):
//!   - Ordinal `#2619` (`QueryDisplayConfig2`, RVA `0x5ef60..0x5ef86`, unnamed):
//!     5-arg Win64 wrapper passing `(flags, num_paths, paths, out_topology_id,
//!     out_state_token)` to `win32u!NtUserQueryDisplayConfig` and tail-jumping to
//!     `ntdll!RtlNtStatusToDosError`.
//!   - Ordinal `#2618` (`SetDisplayConfig2`, RVA `0x6e690..0x6e6b6`, unnamed):
//!     5-arg Win64 wrapper passing `(num_paths, paths, flags, state_token,
//!     broker_handle)` to `win32u!NtUserSetDisplayConfig` and tail-jumping to
//!     `ntdll!RtlNtStatusToDosError`.
//!   - `QueryDisplayConfig` internal->public converter (`0x3c4e0..0x3c870`):
//!     proves status bits 56 (`targetAvailable`), 58 (`FORCED_AVAILABILITY_BOOT`),
//!     61 (`TARGET_IN_USE`), 62 (`SOURCE_IN_USE`), and 63 (`PATH_ACTIVE`) in the
//!     216-byte (`0xD8`) `DISPLAYCONFIG_PATH_INFO_INTERNAL` record.
//! - `win32kbase.sys` (matching `win32kbase.pdb`):
//!   - `NtUserQueryDisplayConfig` (RVA `0x366f0..0x36f48`, SEH filters `0x25456e` / `0x2545a0`):
//!     - Rejects `(flags & !0x77) != 0` and `(flags & 7) not in {1, 2, 4}` with
//!       `STATUS_INVALID_PARAMETER` (`0xC000000D`).
//!     - Probes/reads `*num_paths` (`!= 0`), probes `paths` for write (`*num_paths * 0xd8`,
//!       4-byte aligned), requires `out_topology_id == NULL` unless `QDC_DATABASE_CURRENT`
//!       (`0x4`) is set (when set, probes 4 bytes, 4-byte aligned), and probes optional
//!       `out_state_token` (`0x1c` bytes, 4-byte aligned). Probe exceptions invoke
//!       `SetLastNtError(exc)` and return `STATUS_INVALID_PARAMETER` (`0x58(%rsp)`).
//!     - Captures the 28-byte state token from `pGdiSharedMemory` session counters:
//!       `+0x180090` (`GdiEntry13`), `+0x1800a8` (`gdi32!#1016`), `+0x1800a0` (`gdi32!#1004`),
//!       followed by a zeroed 16-byte activity GUID (`+0x0c..+0x1c`).
//!     - Maps `STATUS_BUFFER_OVERFLOW` (`0x80000005`) to `STATUS_BUFFER_TOO_SMALL`
//!       (`0xC0000023` -> `ERROR_INSUFFICIENT_BUFFER`), passes `0xC0000023` through,
//!       and sanitizes other negative statuses via `0x35b14`.
//!   - `NtUserSetDisplayConfig` (RVA `0x188630..0x188e3d`, SEH filter `0x255110`):
//!     - Rejects `num_paths > 0x400` with `STATUS_INVALID_PARAMETER`.
//!     - When `num_paths > 0`, probes `paths` for read (`num_paths * 0xd8`, 4-byte aligned)
//!       and filters to active paths (`flags & FLAG_ACTIVE != 0`).
//!     - When `state_token != NULL`, probes `0x1c` bytes (4-byte aligned) and checks
//!       `DrvNeedDisplayStateCheck` (`0x193280`: sentinel `u32::MAX` x3 skips check) and
//!       `DrvIsDisplayStateCurrent` (`0x19d414`: compares against `+0x180090`, `+0x1800a8`,
//!       `+0x1800a0`, returning `STATUS_GRAPHICS_STALE_VIDPN_TOPOLOGY = 0xC01E0337` on drift).
//!     - `xxxUserSetDisplayConfig` (`0x188e50`) enforces `((flags & 0x10000) != 0) ==
//!       !broker_handle.is_null()` (`STATUS_INVALID_PARAMETER`), then calls
//!       `DrvSetDisplayConfigValidateParams` (`0x1dffcc`).
//!     - `DrvSetDisplayConfigValidateParams` enforces non-broker mask `0xFFFD_4000`,
//!       `SDC_VALIDATE ^ SDC_APPLY`, flag interdependencies, `SDC_TOPOLOGY_SUPPLIED`
//!       strict `0x800C_F000_0000_0000` path flag mask (`0xC00000F2`), and full `0xD8`
//!       path validation (`0x802C_F190_0183_0F8F` / `0x0000_0180_0182_0B8F`).
//!     - Non-broker `STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN` (`0xC01E0306`) maps
//!       to `0x8007064A` (`RtlNtStatusToDosError` -> `1610 = ERROR_BAD_CONFIGURATION`),
//!       and remaining negative statuses sanitize through `0x35b14`.
//!
//! # Documented limits
//! - `query_config2` populates live guest-local `0xD8` paths from `user32::monitor`,
//!   `DisplayConfigGetDeviceInfo`, and genuine `gdi32` session uniqueness counters.
//! - `set_config2` performs real consumer validation against live guest monitors and
//!   supported display modes for `SDC_VALIDATE` (`SDC_USE_SUPPLIED_DISPLAY_CONFIG`,
//!   `SDC_TOPOLOGY_SUPPLIED`, and `SDC_TOPOLOGY_*`).
//! - Brokered calls (`SDC_INTERNAL_BROKER` with non-null `broker_handle`) and
//!   `SDC_APPLY` calls are validated for flags/pointers/state-token first and then
//!   honestly rejected with `STATUS_NOT_SUPPORTED` (`ERROR_NOT_SUPPORTED`); zero host
//!   or unbacked state mutations occur.

use super::*;
use crate::macos::display::Monitor;
use crate::user32::{misc::station, RECT};

const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as NTSTATUS;
const STATUS_NO_MEMORY: NTSTATUS = 0xC000_0017u32 as NTSTATUS;
const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022u32 as NTSTATUS;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER_5: NTSTATUS = 0xC000_00F3u32 as NTSTATUS;
const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x8000_0005u32 as NTSTATUS;
const STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN: NTSTATUS = 0xC01E_0306u32 as NTSTATUS;
const STATUS_GRAPHICS_STALE_VIDPN_TOPOLOGY: NTSTATUS = 0xC01E_0337u32 as NTSTATUS;
const HRESULT_ERROR_BAD_CONFIGURATION: NTSTATUS = 0x8007_064Au32 as NTSTATUS;

const ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY: u32 = 0xC026_2337;

// QueryDisplayConfig2 flags (win32kbase NtUserQueryDisplayConfig 0x367b0..0x367d8).
const QDC_ALL_PATHS: u32 = 0x0000_0001;
const QDC_ONLY_ACTIVE_PATHS: u32 = 0x0000_0002;
const QDC_DATABASE_CURRENT: u32 = 0x0000_0004;
const QDC_ALLOWED_MASK: u32 = 0x0000_0077;

// Topology IDs (dxgkrnl 0x33a05c).
const DISPLAYCONFIG_TOPOLOGY_EXTEND: u32 = 4;

// QueryDisplayConfig-only status bits in DISPLAYCONFIG_PATH_INFO_INTERNAL::flags
// proven from user32!QueryDisplayConfig (0x3c737..0x3c867).
const FLAG_TARGET_AVAILABLE: u64 = 1 << 56;
const FLAG_TARGET_FORCED_AVAILABILITY_BOOT: u64 = 1 << 58;
const FLAG_TARGET_IN_USE: u64 = 1 << 61;
const FLAG_SOURCE_IN_USE: u64 = 1 << 62;

// SDC_TOPOLOGY_SUPPLIED allowed internal path flag bits (win32kbase 0x1e0903:
// disallow mask 0x7FF3_0FFF_FFFF_FFFF -> allowed 0x800C_F000_0000_0000).
const ALLOWED_TOPOLOGY_SUPPLIED_FLAGS: u64 = FLAG_ACTIVE
    | FLAG_VIRTUALIZATION
    | FLAG_CLONE_GROUP
    | FLAG_OUTPUT_TECH
    | FLAG_TARGET_ID
    | FLAG_SOURCE_ID
    | FLAG_ADAPTER_LUID;

// SetDisplayConfig2 flags (win32kbase DrvSetDisplayConfigValidateParams 0x1dffcc..0x1e0b23).
const SDC_TOPOLOGY_ALL: u32 = 0x0000_000F;
const SDC_TOPOLOGY_SUPPLIED: u32 = 0x0000_0010;
const SDC_USE_SUPPLIED_DISPLAY_CONFIG: u32 = 0x0000_0020;
const SDC_VALIDATE: u32 = 0x0000_0040;
const SDC_APPLY: u32 = 0x0000_0080;
const SDC_NO_OPTIMIZATION: u32 = 0x0000_0100;
const SDC_SAVE_TO_DATABASE: u32 = 0x0000_0200;
const SDC_ALLOW_CHANGES: u32 = 0x0000_0400;
const SDC_PATH_PERSIST_IF_REQUIRED: u32 = 0x0000_0800;
const SDC_FORCE_MODE_ENUMERATION: u32 = 0x0000_1000;
const SDC_ALLOW_PATH_ORDER_CHANGES: u32 = 0x0000_2000;
const SDC_INTERNAL_BROKER: u32 = 0x0001_0000;

const SDC_DISALLOWED_NON_BROKER: u32 = 0xFFFD_4000;
const SDC_DISALLOWED_BROKER: u32 = 0xC7FC_4000;

const _: () = {
    assert!(!ALLOWED_TOPOLOGY_SUPPLIED_FLAGS == 0x7FF3_0FFF_FFFF_FFFF);
    assert!(ALLOWED_TOPOLOGY_SUPPLIED_FLAGS == 0x800C_F000_0000_0000);
    assert!((QDC_ALLOWED_MASK & !0x77) == 0);
    assert!((!QDC_ALLOWED_MASK) == 0xFFFF_FF88);
};

/// Capture the three genuine session-level `pGdiSharedMemory` uniqueness counters
/// used by retail `NtUserQueryDisplayConfig` (`0x36df8..0x36e18`) and
/// `DrvIsDisplayStateCurrent` (`0x19d441..0x19d466`):
/// - `[0]`: `+0x180090` (`GdiEntry13` / `DdQueryDisplaySettingsUniqueness`)
/// - `[1]`: `+0x1800a8` (`gdi32!#1016` / `DrvQueryMonitorUniqueness`)
/// - `[2]`: `+0x1800a0` (`gdi32!#1004` / `DrvQueryAdapterPopulationUniqueness`)
use crate::misc::gdi32::display_state_counters;

fn encode_state_token(counters: [u32; 3]) -> [u8; STATE_TOKEN_SIZE] {
    let mut tok = [0u8; STATE_TOKEN_SIZE];
    tok[0..4].copy_from_slice(&counters[0].to_le_bytes());
    tok[4..8].copy_from_slice(&counters[1].to_le_bytes());
    tok[8..12].copy_from_slice(&counters[2].to_le_bytes());
    // Bytes 12..28 (+0x0c..+0x1c): ActivityId GUID, zeroed on QueryDisplayConfig2.
    tok
}

fn token_counters(tok: &[u8; STATE_TOKEN_SIZE]) -> [u32; 3] {
    [
        u32::from_le_bytes([tok[0], tok[1], tok[2], tok[3]]),
        u32::from_le_bytes([tok[4], tok[5], tok[6], tok[7]]),
        u32::from_le_bytes([tok[8], tok[9], tok[10], tok[11]]),
    ]
}

/// Retail `DrvNeedDisplayStateCheck` (`win32kbase.sys` RVA `0x193280`):
/// a token whose three counter dwords are all `0xFFFF_FFFF` bypasses state checks.
fn need_display_state_check(tok: &[u8; STATE_TOKEN_SIZE]) -> bool {
    let c = token_counters(tok);
    !(c[0] == u32::MAX && c[1] == u32::MAX && c[2] == u32::MAX)
}

/// Retail `DrvIsDisplayStateCurrent` (`win32kbase.sys` RVA `0x19d414`).
unsafe fn is_display_state_current(check_settings: bool, tok: &[u8; STATE_TOKEN_SIZE]) -> bool {
    let live = display_state_counters();
    let supplied = token_counters(tok);
    if check_settings && supplied[0] != live[0] {
        return false;
    }
    supplied[1] == live[1] && supplied[2] == live[2]
}

/// Retail `win32kbase.sys` RVA `0x35b14` NTSTATUS sanitizer shared by
/// `NtUserQueryDisplayConfig` (`0x36dd1`) and `NtUserSetDisplayConfig` (`0x188cab`).
fn sanitize_ccd_status(status: NTSTATUS) -> NTSTATUS {
    if status >= 0 {
        return status;
    }
    let u = status as u32;
    match u {
        0xC000_000D
        | 0xC000_0017
        | 0xC000_0022
        | 0xC000_0030
        | 0xC000_00BB
        | 0xC000_00EF..=0xC000_00FA => status,
        _ => STATUS_UNSUCCESSFUL,
    }
}

/// Retail `user32!#2619` / `#2618` tail-jump to `ntdll!RtlNtStatusToDosError`,
/// including retail `STATUS_GRAPHICS_STALE_VIDPN_TOPOLOGY` (`0xC01E0337`) ->
/// `ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY` (`0xC0262337`) mapping.
unsafe fn ntstatus_to_ccd_dos_error(status: NTSTATUS) -> u32 {
    if status == STATUS_GRAPHICS_STALE_VIDPN_TOPOLOGY {
        crate::teb::set_last_status(status as u32);
        return ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY;
    }
    crate::ntdll::RtlNtStatusToDosError(status)
}

/// Retail `win32kbase.sys` SEH probe filter (`0x25456e` / `0x2545a0` / `0x255110`):
/// invokes `SetLastNtError(exc)` (`UserSetLastError(RtlNtStatusToDosError(exc))`)
/// and causes the `__except` handler to return `STATUS_INVALID_PARAMETER`.
unsafe fn seh_probe_error(exc: NTSTATUS) -> NTSTATUS {
    crate::teb::set_last_error(crate::ntdll::ntstatus_to_win32(exc as u32));
    STATUS_INVALID_PARAMETER
}

unsafe fn probe_readable_aligned(ptr: *const u8, len: usize, align: usize) -> Result<(), NTSTATUS> {
    if len == 0 {
        return Ok(());
    }
    let addr = ptr as usize;
    if addr == 0 {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    if addr & (align - 1) != 0 {
        return Err(STATUS_DATATYPE_MISALIGNMENT);
    }
    if !memory::guest_io_accessible(addr, len, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(())
}

unsafe fn compute_topology_id(monitors: &[Monitor], luid: u64) -> u32 {
    if monitors.len() > 1 {
        DISPLAYCONFIG_TOPOLOGY_EXTEND
    } else if monitors.len() == 1 {
        let base_tech =
            query_device_info_u32(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_BASE_TYPE, luid, 0)
                .unwrap_or(DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL);
        if base_tech == 0x8000_0000 {
            DISPLAYCONFIG_TOPOLOGY_INTERNAL
        } else {
            DISPLAYCONFIG_TOPOLOGY_EXTERNAL
        }
    } else {
        DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32
    }
}

/// Populate one 216-byte (`0xD8`) `DISPLAYCONFIG_PATH_INFO_INTERNAL` entry from live
/// guest monitor state matching `dxgkrnl` `0x2ae79c` + `0x2afa50` and `user32` `0x3c4e0`.
unsafe fn build_query_path_entry(
    idx: u32,
    mon: &Monitor,
    luid: u64,
    database: bool,
) -> Result<[u8; PATH_INFO_INTERNAL_SIZE], NTSTATUS> {
    let disable_virt = query_device_info_u32(
        DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION,
        luid,
        idx,
    )
    .ok_or(STATUS_NOT_SUPPORTED)?
        != 0;
    let virt_flags: u8 = if disable_virt { 0 } else { 1 };
    let base_tech =
        query_device_info_u32(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_BASE_TYPE, luid, idx)
            .ok_or(STATUS_NOT_SUPPORTED)?;

    let w = mon.rect.width().max(1) as u32;
    let h = mon.rect.height().max(1) as u32;
    let (rnum, rden) = mon.refresh_rational();
    let hz = mon.refresh_hz.max(1);
    let pixel_rate = (u64::from(w) * u64::from(h))
        .checked_mul(u64::from(hz))
        .ok_or(STATUS_NOT_SUPPORTED)?;
    let hsync_num = h.checked_mul(hz).ok_or(STATUS_NOT_SUPPORTED)?;

    let mut out = [0u8; PATH_INFO_INTERNAL_SIZE];
    let mut out_flags =
        BASE_OUTPUT_FLAGS | FLAG_SOURCE_IN_USE | FLAG_TARGET_IN_USE | FLAG_TARGET_AVAILABLE;
    if !disable_virt {
        out_flags |= FLAG_DESKTOP_IMAGE_CLIP;
    }
    if monitor::target_boot_persistence(idx as usize) {
        out_flags |= FLAG_TARGET_FORCED_AVAILABILITY_BOOT;
    }

    wr_u64(&mut out, 0x00, out_flags);
    wr_u64(&mut out, 0x08, 0);
    wr_u64(&mut out, 0x10, luid);
    wr_u32(&mut out, 0x18, idx);
    wr_u32(&mut out, 0x1C, idx);

    // DISPLAYCONFIG_VIDEO_SIGNAL_INFO @ +0x20..+0x50
    wr_u64(&mut out, 0x20, pixel_rate);
    wr_u32(&mut out, 0x28, hsync_num);
    wr_u32(&mut out, 0x2C, 1);
    wr_u32(&mut out, 0x30, rnum);
    wr_u32(&mut out, 0x34, rden);
    wr_u32(&mut out, 0x38, w);
    wr_u32(&mut out, 0x3C, h);
    if !database {
        wr_u32(&mut out, 0x40, w);
        wr_u32(&mut out, 0x44, h);
    }
    wr_u32(&mut out, 0x48, D3DKMDT_VSS_OTHER);
    wr_u32(&mut out, 0x4C, DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE);

    // Target output technology + base output technology + usage
    wr_u32(
        &mut out,
        0x50,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL,
    );
    wr_u32(&mut out, 0x54, base_tech);
    wr_u32(&mut out, 0xBC, 0); // D3DKMT_DISPLAY_TARGET_USAGE_STANDARD

    // Source mode
    wr_u32(&mut out, 0x58, w);
    wr_u32(&mut out, 0x5C, h);
    wr_u32(&mut out, 0x60, D3DDDIFMT_A8R8G8B8);
    out[0x64] = 0; // stereo = FALSE
    out[0x65] = virt_flags;

    // Rotation & scaling
    wr_u32(&mut out, 0x68, DISPLAYCONFIG_ROTATION_IDENTITY);
    wr_u32(&mut out, 0x6C, DISPLAYCONFIG_SCALING_IDENTITY);
    wr_u32(&mut out, 0x70, DISPLAYCONFIG_SCALING_IDENTITY);

    // Actual monitor desktop position & content size
    wr_i32(&mut out, 0x74, mon.rect.left);
    wr_i32(&mut out, 0x78, mon.rect.top);
    wr_u32(&mut out, 0x7C, w);
    wr_u32(&mut out, 0x80, h);

    // Desktop image clip (when virtual resolution is enabled)
    if !disable_virt {
        wr_i32(&mut out, 0x8C, 0);
        wr_i32(&mut out, 0x90, 0);
        wr_i32(&mut out, 0x94, w as i32);
        wr_i32(&mut out, 0x98, h as i32);
    }

    // Distinct non-cloned clone group ID per path
    wr_u32(&mut out, 0x9C, idx);
    wr_u32(&mut out, 0xA0, 0);
    wr_u32(&mut out, 0xA4, 0);

    // Virtual refresh rate & divider
    wr_u32(&mut out, 0xC4, rnum);
    wr_u32(&mut out, 0xC8, rden);
    wr_u32(&mut out, 0xD4, 1);

    Ok(out)
}

/// Retail `win32kbase!NtUserQueryDisplayConfig` (RVA `0x366f0`) semantics on `0xD8` paths.
unsafe fn nt_query_display_config(
    flags: u32,
    num_paths: *mut u32,
    paths: *mut u8,
    out_topology_id: *mut u32,
    out_state_token: *mut u8,
) -> NTSTATUS {
    // 1. Validate flags (0x367b0..0x367d8).
    if (flags & !QDC_ALLOWED_MASK) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let scope = flags & 0x7;
    if !matches!(
        scope,
        QDC_ALL_PATHS | QDC_ONLY_ACTIVE_PATHS | QDC_DATABASE_CURRENT
    ) {
        return STATUS_INVALID_PARAMETER;
    }
    let database = scope == QDC_DATABASE_CURRENT;

    // 2. Probe & read *num_paths (0x36817..0x36838).
    let cap_paths = match probe_and_read_u32_rw(num_paths) {
        Ok(n) => n,
        Err(exc) => return seh_probe_error(exc),
    };
    if cap_paths == 0 {
        return STATUS_INVALID_PARAMETER;
    }

    // 3. Probe paths array for write with 4-byte alignment (0x3683e..0x36872).
    let Some(cap_bytes) = (cap_paths as usize).checked_mul(PATH_INFO_INTERNAL_SIZE) else {
        return seh_probe_error(STATUS_ACCESS_VIOLATION);
    };
    if let Err(exc) = probe_writable_aligned(paths, cap_bytes, 4) {
        return seh_probe_error(exc);
    }

    // 4. Validate & probe out_topology_id (0x3697e..0x369cb).
    if database {
        if let Err(exc) = probe_writable_aligned(out_topology_id.cast(), 4, 4) {
            return seh_probe_error(exc);
        }
    } else if !out_topology_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    // 5. Probe optional out_state_token for write, 0x1c bytes, 4-byte aligned (0x36996..0x369ff).
    if !out_state_token.is_null() {
        if let Err(exc) = probe_writable_aligned(out_state_token, STATE_TOKEN_SIZE, 4) {
            return seh_probe_error(exc);
        }
    }

    // 6. Capture genuine session counters before querying (0x36de1..0x36e2a).
    let token_bytes = if !out_state_token.is_null() {
        Some(encode_state_token(display_state_counters()))
    } else {
        None
    };

    // 7. Snapshot live guest monitors & build 0xD8 internal path array.
    let monitors = monitor::guest_monitors(database);
    if monitors.is_empty() {
        return STATUS_UNSUCCESSFUL;
    }
    let luid = monitor::ccd_adapter_luid();
    let required = match u32::try_from(monitors.len()) {
        Ok(n) => n,
        Err(_) => return STATUS_NO_MEMORY,
    };

    if cap_paths < required {
        if database {
            if let Err(exc) = write_u32_guest(out_topology_id, DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32)
            {
                return seh_probe_error(exc);
            }
        }
        if let Some(tok) = token_bytes {
            if memory::write_guest_io_bytes(out_state_token, &tok).is_err() {
                return seh_probe_error(STATUS_ACCESS_VIOLATION);
            }
        }
        return STATUS_BUFFER_TOO_SMALL;
    }

    let mut out_buf = vec![0u8; monitors.len() * PATH_INFO_INTERNAL_SIZE];
    for (i, mon) in monitors.iter().enumerate() {
        let entry = match build_query_path_entry(i as u32, mon, luid, database) {
            Ok(e) => e,
            Err(st) => {
                let norm = if st == STATUS_BUFFER_OVERFLOW {
                    STATUS_BUFFER_TOO_SMALL
                } else if st == STATUS_BUFFER_TOO_SMALL {
                    st
                } else {
                    sanitize_ccd_status(st)
                };
                if database {
                    let _ = write_u32_guest(out_topology_id, DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32);
                }
                return norm;
            }
        };
        let off = i * PATH_INFO_INTERNAL_SIZE;
        out_buf[off..off + PATH_INFO_INTERNAL_SIZE].copy_from_slice(&entry);
    }

    let topo_id = if database {
        compute_topology_id(&monitors, luid)
    } else {
        DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32
    };

    // 8. Copy results back to user space (0x36d2a..0x36d8b).
    if memory::write_guest_io_bytes(paths, &out_buf).is_err() {
        return seh_probe_error(STATUS_ACCESS_VIOLATION);
    }
    if let Err(exc) = write_u32_guest(num_paths, required) {
        return seh_probe_error(exc);
    }
    if database {
        if let Err(exc) = write_u32_guest(out_topology_id, topo_id) {
            return seh_probe_error(exc);
        }
    }
    if let Some(tok) = token_bytes {
        if memory::write_guest_io_bytes(out_state_token, &tok).is_err() {
            return seh_probe_error(STATUS_ACCESS_VIOLATION);
        }
    }

    STATUS_SUCCESS
}

// Validate the path set before consulting individual monitor capabilities.
// One guest adapter, one independent source and clone group per target.
fn validate_path_set(
    paths: &[[u8; PATH_INFO_INTERNAL_SIZE]],
    topology: bool,
) -> Result<(), NTSTATUS> {
    let mut sources = std::collections::HashMap::new();
    let mut groups = std::collections::HashMap::new();
    let mut origin = topology;
    for raw in paths {
        let in_flags = rd_u64(raw, 0x00);
        let pins = rd_u64(raw, 0x08);
        if topology && in_flags & !ALLOWED_TOPOLOGY_SUPPLIED_FLAGS != 0 {
            return Err(STATUS_INVALID_PARAMETER_4);
        }
        if in_flags & !ALLOWED_INPUT_FLAGS != 0
            || in_flags & REQUIRED_INPUT_FLAGS != REQUIRED_INPUT_FLAGS
            || pins & !ALLOWED_INPUT_FLAGS2 != 0
            || pins & !in_flags != 0
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let group = rd_u32(raw, 0x9c);
        let source = (rd_u64(raw, 0x10), rd_u32(raw, 0x18));
        if sources
            .insert(source, group)
            .is_some_and(|old| old != group)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let virt = (in_flags & FLAG_VIRTUALIZATION != 0).then_some(raw[0x65]);
        if let Some(previous) = groups.insert(group, virt) {
            if previous != virt {
                return Err(STATUS_INVALID_PARAMETER_4);
            }
            return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
        }
        origin |= in_flags & FLAG_POSITION == 0 || (rd_i32(raw, 0x74), rd_i32(raw, 0x78)) == (0, 0);
    }
    if !origin {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(())
}

/// Real consumer validation for `SDC_USE_SUPPLIED_DISPLAY_CONFIG` active `0xD8` paths
/// against live guest monitors and supported display modes.
unsafe fn validate_supplied_paths(
    active_paths: &[[u8; PATH_INFO_INTERNAL_SIZE]],
    flags: u32,
) -> Result<(), NTSTATUS> {
    let topology = flags & SDC_TOPOLOGY_SUPPLIED != 0;
    validate_path_set(active_paths, topology)?;
    let monitors = monitor::guest_monitors(false);
    if monitors.is_empty() {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let luid = monitor::ccd_adapter_luid();
    let allow_changes = (flags & SDC_ALLOW_CHANGES) != 0;
    let single_surface = crate::macos::single_surface_mode();
    let macos_active = crate::macos::active();

    let mut seen = vec![false; monitors.len()];
    let mut candidate_rects: Vec<RECT> = Vec::with_capacity(active_paths.len());
    for (index, raw) in active_paths.iter().enumerate() {
        let in_flags = rd_u64(raw, 0x00);
        let in_flags2 = rd_u64(raw, 0x08);

        let flexible = |field| allow_changes && in_flags2 & field == 0;

        let in_luid = rd_u64(raw, 0x10);
        let in_source_id = rd_u32(raw, 0x18);
        let in_target_id = rd_u32(raw, 0x1C);

        if in_luid != luid {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let Some(mon) = monitors.get(in_target_id as usize) else {
            return Err(STATUS_INVALID_PARAMETER_2);
        };
        if in_source_id != in_target_id {
            return Err(if (in_source_id as usize) >= monitors.len() {
                STATUS_INVALID_PARAMETER
            } else {
                STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN
            });
        }
        if seen[in_target_id as usize] {
            return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
        }
        seen[in_target_id as usize] = true;
        if in_flags & FLAG_OUTPUT_TECH != 0
            && rd_u32(raw, 0x50) != DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL
        {
            return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
        }

        let disable_virt = query_device_info_u32(
            DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION,
            luid,
            in_target_id,
        )
        .ok_or(STATUS_NOT_SUPPORTED)?
            != 0;
        let virt_flags: u8 = if disable_virt { 0 } else { 1 };
        if (in_flags & FLAG_VIRTUALIZATION) != 0 && raw[0x65] != virt_flags {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if topology {
            if flags & SDC_ALLOW_PATH_ORDER_CHANGES == 0 && in_target_id as usize != index {
                return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
            }
            continue;
        }
        if in_flags & (FLAG_CONTENT_OVERRIDE | FLAG_SOURCE_META) != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }

        // Position check (0x1e0e78..0x1e0ea8, 0x1e1481).
        let (pos_x, pos_y) = if (in_flags & FLAG_POSITION) != 0 {
            (rd_i32(raw, 0x74), rd_i32(raw, 0x78))
        } else {
            (mon.rect.left, mon.rect.top)
        };
        if mon.primary && (pos_x != 0 || pos_y != 0) {
            return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
        }

        // Bit 8 (SOURCE_MODE) is mutually exclusive with bits 39/40 (0x1e105f..0x1e10be).
        if (in_flags & FLAG_SOURCE_MODE) != 0
            && (in_flags & (FLAG_PIXEL_FORMAT_ONLY | FLAG_STEREO_ONLY)) != 0
        {
            return Err(STATUS_INVALID_PARAMETER_4);
        }

        // Scanline ordering check (0x1e10d5..0x1e114b).
        if (in_flags & FLAG_TARGET_SCANLINE) != 0 {
            let scanline = rd_u32(raw, 0x4C);
            if !matches!(scanline, 1..=3) {
                return Err(STATUS_INVALID_PARAMETER_4);
            }
            if scanline != DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE {
                return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
            }
        }

        // Target vSyncFreq non-zero check (0x1e114b..0x1e11d6).
        let mut req_vsync: Option<(u32, u32)> = None;
        if (in_flags & FLAG_TARGET_VSYNC) != 0 {
            let num = rd_u32(raw, 0x30);
            let den = rd_u32(raw, 0x34);
            if num == 0 || den == 0 {
                return Err(STATUS_INVALID_PARAMETER_4);
            }
            let div = ((rd_u32(raw, 0x48) >> 16) & 0x3F).max(1);
            req_vsync = Some((num, den.checked_mul(div).ok_or(STATUS_INVALID_PARAMETER_4)?));
        }

        // Virtual refresh rate + divider non-zero check (0x1e11d6..0x1e12c7).
        let mut req_vrefresh: Option<(u32, u32)> = None;
        if (in_flags & FLAG_VIRTUAL_REFRESH) != 0 {
            let vnum = rd_u32(raw, 0xC4);
            let vden = rd_u32(raw, 0xC8);
            let vdiv = rd_u32(raw, 0xD4);
            if vnum == 0 || vden == 0 || vdiv == 0 {
                return Err(STATUS_INVALID_PARAMETER_4);
            }
            if !flexible(FLAG_VIRTUAL_REFRESH) && vdiv != 1 {
                return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
            }
            req_vrefresh = Some((vnum, vden));
        }

        // Desktop image clip validation (0x1e12c7..0x1e147c).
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
        }

        // Source mode / pixel format / stereo validation.
        let mut width = mon.rect.width().max(1) as u32;
        let mut height = mon.rect.height().max(1) as u32;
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
                        STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN
                    } else {
                        STATUS_INVALID_PARAMETER
                    },
                );
            }
            if stereo != 0 {
                return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
            }
            width = sw;
            height = sh;
        }
        if (in_flags & FLAG_PIXEL_FORMAT_ONLY) != 0 {
            let fmt = rd_u32(raw, 0x60);
            if fmt != D3DDDIFMT_A8R8G8B8 {
                return Err(
                    if matches!(fmt, D3DDDIFMT_P8 | D3DDDIFMT_R5G6B5 | D3DDDIFMT_R8G8B8) {
                        STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN
                    } else {
                        STATUS_INVALID_PARAMETER
                    },
                );
            }
        }
        if (in_flags & FLAG_STEREO_ONLY) != 0 && raw[0x64] != 0 {
            return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
        }

        if in_flags & FLAG_DESKTOP_IMAGE_CLIP != 0
            && (disable_virt
                || rd_i32(raw, 0x8c) != 0
                || rd_i32(raw, 0x90) != 0
                || rd_u32(raw, 0x94) != width
                || rd_u32(raw, 0x98) != height)
        {
            return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
        }

        // Target active/total size (bit 0) and extended signal (bit 7).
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
            if !flexible(FLAG_TARGET_ACTIVE_TOTAL)
                && (acx != width
                    || acy != height
                    || !matches!((tcx, tcy), (0, 0)) && (tcx, tcy) != (width, height))
            {
                return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
            }
        }
        if (in_flags & FLAG_TARGET_SIGNAL_EXT) != 0 {
            let hnum = rd_u32(raw, 0x28);
            let hden = rd_u32(raw, 0x2C);
            if hnum != 0 && hden == 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
        }

        // Content size (bit 17).
        if (in_flags & FLAG_CONTENT_SIZE) != 0 {
            let cx = rd_u32(raw, 0x7C);
            let cy = rd_u32(raw, 0x80);
            if (cx == 0 || cy == 0) && (in_flags2 & FLAG_CONTENT_SIZE) != 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if (cx, cy) != (0, 0) && !flexible(FLAG_CONTENT_SIZE) && (cx != width || cy != height) {
                return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
            }
        }

        // Rotation (bit 9): identity only.
        if (in_flags & FLAG_ROTATION) != 0 {
            match rd_u32(raw, 0x68) {
                DISPLAYCONFIG_ROTATION_IDENTITY => {}
                2..=4 => return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN),
                _ => return Err(STATUS_INVALID_PARAMETER),
            }
        }

        // Scaling (bit 16): identity or preferred.
        if (in_flags & FLAG_SCALING) != 0 {
            match rd_u32(raw, 0x70) {
                DISPLAYCONFIG_SCALING_IDENTITY | DISPLAYCONFIG_SCALING_PREFERRED => {}
                2..=5 => return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN),
                _ => return Err(STATUS_INVALID_PARAMETER),
            }
        }

        // Wire format (bit 3): RGB 8 bpc only.
        if (in_flags & FLAG_WIRE_FORMAT) != 0 {
            let encoding = rd_u32(raw, 0xB0);
            let bpc = rd_u32(raw, 0xB4);
            let space = rd_u32(raw, 0xB8);
            if !matches!(bpc, 6 | 8 | 10 | 12 | 14 | 16)
                || encoding > 4
                || !matches!(space, 0 | 12 | 30..=33)
            {
                return Err(STATUS_INVALID_PARAMETER);
            }
            if encoding != DISPLAYCONFIG_COLOR_ENCODING_RGB || bpc != 8 || space != 0 {
                return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
            }
        }

        // Real consumer mode check against the live monitor's supported modes.
        let supported = mon.effective_modes(single_surface);
        let rate_matches = |entry_rate: (u32, u32), relax: bool| {
            let vs_ok = req_vsync
                .is_none_or(|r| rates_equal(r, entry_rate) || relax && flexible(FLAG_TARGET_VSYNC));
            let vr_ok = req_vrefresh.is_none_or(|r| {
                rates_equal(r, entry_rate) || relax && flexible(FLAG_VIRTUAL_REFRESH)
            });
            vs_ok && vr_ok
        };
        let matched_mode = supported
            .iter()
            .filter(|e| e.width == width && e.height == height)
            .find(|e| rate_matches((e.refresh_num, e.refresh_den), false))
            .or_else(|| {
                if allow_changes {
                    supported.iter().find(|e| {
                        e.width == width
                            && e.height == height
                            && rate_matches((e.refresh_num, e.refresh_den), true)
                    })
                } else {
                    None
                }
            })
            .ok_or(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN)?;
        if in_flags & FLAG_TARGET_SIGNAL_EXT != 0 && !flexible(FLAG_TARGET_SIGNAL_EXT) {
            let horizontal = height
                .checked_mul(matched_mode.refresh_hz_rounded())
                .ok_or(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN)?;
            let pixel_rate = rd_u64(raw, 0x20);
            let hsync = (rd_u32(raw, 0x28), rd_u32(raw, 0x2c));
            if (pixel_rate != 0 && pixel_rate != u64::from(width) * u64::from(horizontal))
                || (hsync.0 != 0 && !rates_equal(hsync, (horizontal, 1)))
                || !matches!(rd_u32(raw, 0x48) & 0xffff, 0 | D3DKMDT_VSS_OTHER)
            {
                return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
            }
        }

        // Candidate desktop geometry bounds & overlap check.
        let w_i32 =
            i32::try_from(width).map_err(|_| STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN)?;
        let h_i32 =
            i32::try_from(height).map_err(|_| STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN)?;
        let right = pos_x
            .checked_add(w_i32)
            .ok_or(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN)?;
        let bottom = pos_y
            .checked_add(h_i32)
            .ok_or(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN)?;
        let rect = RECT::new(pos_x, pos_y, right, bottom);
        if rect != mon.rect
            && [pos_x, pos_y, right, bottom]
                .iter()
                .any(|n| i16::try_from(*n).is_err())
        {
            return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
        }
        if macos_active
            && (rect != mon.rect
                || !rates_equal(
                    mon.refresh_rational(),
                    (matched_mode.refresh_num, matched_mode.refresh_den),
                ))
        {
            return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
        }
        for prev in &candidate_rects {
            if prev.intersect(&rect).is_some() {
                return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
            }
        }
        candidate_rects.push(rect);
    }

    if seen.contains(&false) {
        return Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
    }
    Ok(())
}

/// Retail `win32kbase!NtUserSetDisplayConfig` (RVA `0x188630`) + `xxxUserSetDisplayConfig`
/// (`0x188e50`) + `DrvSetDisplayConfigValidateParams` (`0x1dffcc`) on `0xD8` paths.
unsafe fn nt_set_display_config(
    num_paths: u32,
    paths: *const u8,
    flags: u32,
    state_token: *const u8,
    broker_handle: HANDLE,
) -> NTSTATUS {
    // Before the copy, the kernel's local token is zero-filled. The common
    // failure exit still checks it if a token pointer was supplied (0x188db6).
    let early_error = |status| {
        if !state_token.is_null() && !is_display_state_current(false, &[0; STATE_TOKEN_SIZE]) {
            STATUS_GRAPHICS_STALE_VIDPN_TOPOLOGY
        } else {
            status
        }
    };
    // 1. Interactive window station check (0x18877d..0x1887d4 / 0x188f44..0x188fc5).
    if !station::on_interactive_station() {
        return early_error(STATUS_ACCESS_DENIED);
    }

    // 2. Max path count check (0x1887d4..0x1887e2).
    if num_paths > MAX_PATH_COUNT {
        return early_error(STATUS_INVALID_PARAMETER);
    }

    // 3. Probe & filter active 0xD8 paths when num_paths > 0 (0x188809..0x188aa4).
    let mut active_paths: Vec<[u8; PATH_INFO_INTERNAL_SIZE]> = Vec::new();
    if num_paths > 0 {
        let total_bytes = (num_paths as usize) * PATH_INFO_INTERNAL_SIZE;
        if let Err(exc) = probe_readable_aligned(paths, total_bytes, 4) {
            return early_error(seh_probe_error(exc));
        }
        let mut raw_buf = vec![0u8; total_bytes];
        if memory::read_guest_io_bytes(paths, &mut raw_buf).is_err() {
            return early_error(seh_probe_error(STATUS_ACCESS_VIOLATION));
        }
        for i in 0..num_paths as usize {
            let off = i * PATH_INFO_INTERNAL_SIZE;
            let mut entry = [0u8; PATH_INFO_INTERNAL_SIZE];
            entry.copy_from_slice(&raw_buf[off..off + PATH_INFO_INTERNAL_SIZE]);
            if (rd_u64(&entry, 0x00) & FLAG_ACTIVE) != 0 {
                active_paths.push(entry);
            }
        }
    }

    // 4. Probe & copy optional 0x1c state_token (0x188ab0..0x188b1a).
    let local_token: Option<[u8; STATE_TOKEN_SIZE]> = if !state_token.is_null() {
        if let Err(exc) = probe_readable_aligned(state_token, STATE_TOKEN_SIZE, 4) {
            return early_error(seh_probe_error(exc));
        }
        let mut tok = [0u8; STATE_TOKEN_SIZE];
        if memory::read_guest_io_bytes(state_token, &mut tok).is_err() {
            return early_error(seh_probe_error(STATUS_ACCESS_VIOLATION));
        }
        Some(tok)
    } else {
        None
    };

    // 5. Pre-call display state token check (0x188b59..0x188ba2).
    if let Some(ref tok) = local_token {
        if need_display_state_check(tok) && !is_display_state_current(true, tok) {
            return STATUS_GRAPHICS_STALE_VIDPN_TOPOLOGY;
        }
    }

    // 6. Execute xxxUserSetDisplayConfig + DrvSetDisplayConfigValidateParams.
    let raw_status = execute_set_display_config(&active_paths, flags, broker_handle);

    // 7. Retail NtUserSetDisplayConfig status normalization (0x188c8d..0x188cc0).
    let mut status = if matches!(raw_status, STATUS_BUFFER_TOO_SMALL | STATUS_BUFFER_OVERFLOW) {
        STATUS_BUFFER_TOO_SMALL
    } else if (flags & SDC_INTERNAL_BROKER) != 0 {
        raw_status
    } else if raw_status == STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN {
        HRESULT_ERROR_BAD_CONFIGURATION
    } else {
        sanitize_ccd_status(raw_status)
    };

    // 8. Post-failure staleness override (0x188d63..0x188ddd).
    if status < 0 {
        if let Some(ref tok) = local_token {
            if need_display_state_check(tok) && !is_display_state_current(false, tok) {
                status = STATUS_GRAPHICS_STALE_VIDPN_TOPOLOGY;
            }
        }
    }

    status
}

unsafe fn execute_set_display_config(
    active_paths: &[[u8; PATH_INFO_INTERNAL_SIZE]],
    flags: u32,
    broker_handle: HANDLE,
) -> NTSTATUS {
    // Broker flag <-> broker_handle parity (xxxUserSetDisplayConfig 0x188fd6..0x18900a).
    let is_broker = (flags & SDC_INTERNAL_BROKER) != 0;
    if is_broker != !broker_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    // DrvSetDisplayConfigValidateParams (0x1e0467..0x1e0569):
    if is_broker {
        if (flags & SDC_DISALLOWED_BROKER) != 0 {
            return STATUS_INVALID_PARAMETER_5;
        }
        if (flags & (SDC_TOPOLOGY_ALL | SDC_TOPOLOGY_SUPPLIED)) != 0
            || (flags & SDC_SAVE_TO_DATABASE) != 0
        {
            return STATUS_NOT_SUPPORTED;
        }
    } else if (flags & SDC_DISALLOWED_NON_BROKER) != 0 {
        return STATUS_INVALID_PARAMETER_5;
    }

    // Exactly one of SDC_VALIDATE (0x40) or SDC_APPLY (0x80) (0x1e0569..0x1e05c4).
    let action = flags & (SDC_VALIDATE | SDC_APPLY);
    if action == 0 || action == (SDC_VALIDATE | SDC_APPLY) {
        return STATUS_INVALID_PARAMETER_5;
    }

    // SDC_NO_OPTIMIZATION requires SDC_APPLY (0x1e05c9..0x1e0614).
    if (flags & (SDC_NO_OPTIMIZATION | SDC_APPLY)) == SDC_NO_OPTIMIZATION {
        return STATUS_INVALID_PARAMETER_5;
    }

    // SDC_FORCE_MODE_ENUMERATION requires SDC_APPLY | SDC_USE_SUPPLIED (0x1e0619..0x1e0674).
    if (flags & SDC_FORCE_MODE_ENUMERATION) != 0
        && (flags & (SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG))
            != (SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG)
    {
        return STATUS_INVALID_PARAMETER_5;
    }

    // SDC_ALLOW_PATH_ORDER_CHANGES requires SDC_TOPOLOGY_SUPPLIED (0x1e0679..0x1e06cf).
    if (flags & SDC_ALLOW_PATH_ORDER_CHANGES) != 0 && (flags & SDC_TOPOLOGY_SUPPLIED) == 0 {
        return STATUS_INVALID_PARAMETER_5;
    }

    // Brokered requests are rejected honestly after structural flag validation.
    if is_broker {
        return STATUS_NOT_SUPPORTED;
    }

    let has_topology = (flags & (SDC_TOPOLOGY_ALL | SDC_TOPOLOGY_SUPPLIED)) != 0;
    if has_topology {
        // Topology modes cannot combine with ALLOW_CHANGES, USE_SUPPLIED, or SAVE_TO_DATABASE (0x1e06d4..0x1e07c6).
        if (flags & (SDC_ALLOW_CHANGES | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_SAVE_TO_DATABASE))
            != 0
        {
            return STATUS_INVALID_PARAMETER_5;
        }
        if (flags & SDC_TOPOLOGY_SUPPLIED) != 0 {
            if (flags & SDC_TOPOLOGY_ALL) != 0 || (flags & SDC_PATH_PERSIST_IF_REQUIRED) != 0 {
                return STATUS_INVALID_PARAMETER_5;
            }
            if active_paths.is_empty() {
                return STATUS_INVALID_PARAMETER_2;
            }
            if let Err(st) = validate_supplied_paths(active_paths, flags) {
                return st;
            }
        } else {
            if !active_paths.is_empty() {
                return STATUS_INVALID_PARAMETER_2;
            }
            // Validate database topology bit against actual guest monitor topology.
            let monitors = monitor::guest_monitors(true);
            if monitors.is_empty() {
                return STATUS_UNSUCCESSFUL;
            }
            let luid = monitor::ccd_adapter_luid();
            let live_topo = compute_topology_id(&monitors, luid);
            if (flags & SDC_TOPOLOGY_ALL & live_topo) == 0 {
                return STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN;
            }
        }
    } else {
        // Non-topology mode requires USE_SUPPLIED and forbids PATH_PERSIST_IF_REQUIRED (0x1e09e8..0x1e0b23).
        if (flags & SDC_USE_SUPPLIED_DISPLAY_CONFIG) == 0
            || (flags & SDC_PATH_PERSIST_IF_REQUIRED) != 0
        {
            return STATUS_INVALID_PARAMETER_5;
        }
        if active_paths.is_empty() {
            return STATUS_INVALID_PARAMETER_2;
        }
        if let Err(st) = validate_supplied_paths(active_paths, flags) {
            return st;
        }
    }

    // Apply path is unsupported for private 0xD8 configurations; never fake apply success.
    if (flags & SDC_APPLY) != 0 {
        return STATUS_NOT_SUPPORTED;
    }

    STATUS_SUCCESS
}

/// `user32!#2619` (`QueryDisplayConfig2`, `user32.dll` RVA `0x5ef60`).
/// Thin 5-arg Win64 wrapper invoking `NtUserQueryDisplayConfig` and tail-jumping
/// to `ntdll!RtlNtStatusToDosError`.
pub(crate) unsafe extern "win64" fn query_config2(
    flags: u32,
    num_paths: *mut u32,
    paths: *mut u8,
    out_topology_id: *mut u32,
    out_state_token: *mut u8,
) -> u32 {
    let status = nt_query_display_config(flags, num_paths, paths, out_topology_id, out_state_token);
    ntstatus_to_ccd_dos_error(status)
}

/// `user32!#2618` (`SetDisplayConfig2`, `user32.dll` RVA `0x6e690`).
/// Thin 5-arg Win64 wrapper invoking `NtUserSetDisplayConfig` and tail-jumping
/// to `ntdll!RtlNtStatusToDosError`.
pub(crate) unsafe extern "win64" fn set_config2(
    num_paths: u32,
    paths: *const u8,
    flags: u32,
    state_token: *const u8,
    broker_handle: HANDLE,
) -> u32 {
    let status = nt_set_display_config(num_paths, paths, flags, state_token, broker_handle);
    ntstatus_to_ccd_dos_error(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::display::{self, ScreenDesc};
    use crate::types::err;
    const PUBLIC_PATH_INFO_SIZE: usize = 72;
    const PUBLIC_MODE_INFO_SIZE: usize = 64;
    use std::ptr::{null, null_mut};

    const ERROR_BAD_CONFIGURATION: u32 = 1610;
    const QDC_VIRTUAL_MODE_AWARE: u32 = 0x10;
    const QDC_VIRTUAL_REFRESH_RATE_AWARE: u32 = 0x40;
    const SDC_TOPOLOGY_INTERNAL: u32 = 0x0000_0001;
    const SDC_TOPOLOGY_CLONE: u32 = 0x0000_0002;
    const SDC_TOPOLOGY_EXTEND: u32 = 0x0000_0004;
    const SDC_TOPOLOGY_EXTERNAL: u32 = 0x0000_0008;
    const SDC_VIRTUAL_MODE_AWARE: u32 = 0x0000_8000;
    const SDC_VIRTUAL_REFRESH_RATE_AWARE: u32 = 0x0002_0000;
    const DISPLAYCONFIG_DEVICE_INFO_SET_TARGET_PERSISTENCE: u32 = 5;
    const DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION: u32 = 8;

    #[repr(C, align(8))]
    struct AlignedPathBuf<const N: usize>([u8; N]);

    #[repr(C, align(8))]
    struct AlignedTokenBuf([u8; STATE_TOKEN_SIZE + 8]);

    fn screen(id: u32, x: f64, y: f64, w: f64, h: f64, name: &str) -> ScreenDesc {
        ScreenDesc {
            id,
            frame_pt: (x, y, w, h),
            visible_pt: (x, y, w, h - 40.0),
            backing_scale: 1.0,
            refresh_hz: 60,
            name: name.into(),
        }
    }

    #[test]
    fn query_config2_populates_live_paths_topology_and_session_token() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let displays = display::build_displays(
            &[
                screen(9101, 0.0, 0.0, 1920.0, 1080.0, "Built-in Retina Display"),
                screen(9102, 1920.0, 0.0, 2560.0, 1440.0, "External DP Monitor"),
            ],
            28.0,
            true,
        );
        display::with_test_displays(displays, || {
            crate::macos::with_single_surface_mode(false, || unsafe {
                let luid = monitor::ccd_adapter_luid();

                // Short buffer returns ERROR_INSUFFICIENT_BUFFER without clobbering paths/count.
                let mut short_buf = AlignedPathBuf([0xA5u8; PATH_INFO_INTERNAL_SIZE + 16]);
                let mut short_count = 1u32;
                let mut topo = 0x1234_5678u32;
                let mut tok = AlignedTokenBuf([0x5Au8; STATE_TOKEN_SIZE + 8]);
                assert_eq!(
                    query_config2(
                        QDC_DATABASE_CURRENT | QDC_VIRTUAL_MODE_AWARE,
                        &mut short_count,
                        short_buf.0.as_mut_ptr().add(8),
                        &mut topo,
                        tok.0.as_mut_ptr(),
                    ),
                    err::ERROR_INSUFFICIENT_BUFFER
                );
                assert_eq!(short_count, 1);
                assert_eq!(topo, DISPLAYCONFIG_TOPOLOGY_FORCE_UINT32);
                assert!(short_buf.0.iter().all(|&b| b == 0xA5));
                assert_eq!(&tok.0[STATE_TOKEN_SIZE..], &[0x5Au8; 8]);

                // Enable boot persistence on target 1 to verify bit 58 propagation.
                let mut persist_pkt = [
                    DISPLAYCONFIG_DEVICE_INFO_SET_TARGET_PERSISTENCE,
                    24u32,
                    luid as u32,
                    (luid >> 32) as u32,
                    1u32,
                    1u32,
                ];
                assert_eq!(monitor::DisplayConfigSetDeviceInfo(persist_pkt.as_ptr()), 0);

                // Full two-monitor query with guard bytes around output buffer.
                let mut guarded = AlignedPathBuf([0xCCu8; PATH_INFO_INTERNAL_SIZE * 2 + 16]);
                let mut count = 2u32;
                let mut topo2 = 0u32;
                let mut tok2 = AlignedTokenBuf([0xEEu8; STATE_TOKEN_SIZE + 8]);
                crate::teb::set_last_error(0x4242);
                assert_eq!(
                    query_config2(
                        QDC_DATABASE_CURRENT
                            | QDC_VIRTUAL_MODE_AWARE
                            | QDC_VIRTUAL_REFRESH_RATE_AWARE,
                        &mut count,
                        guarded.0.as_mut_ptr().add(8),
                        &mut topo2,
                        tok2.0.as_mut_ptr(),
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(crate::teb::last_error(), 0x4242);
                assert_eq!(count, 2);
                assert_eq!(topo2, DISPLAYCONFIG_TOPOLOGY_EXTEND);
                assert_eq!(&guarded.0[0..8], &[0xCCu8; 8]);
                assert_eq!(&guarded.0[8 + PATH_INFO_INTERNAL_SIZE * 2..], &[0xCCu8; 8]);
                assert_eq!(&tok2.0[STATE_TOKEN_SIZE..], &[0xEEu8; 8]);

                let mut p0 = [0u8; PATH_INFO_INTERNAL_SIZE];
                let mut p1 = [0u8; PATH_INFO_INTERNAL_SIZE];
                p0.copy_from_slice(&guarded.0[8..8 + PATH_INFO_INTERNAL_SIZE]);
                p1.copy_from_slice(
                    &guarded.0[8 + PATH_INFO_INTERNAL_SIZE..8 + PATH_INFO_INTERNAL_SIZE * 2],
                );

                let expected_base = BASE_OUTPUT_FLAGS
                    | FLAG_DESKTOP_IMAGE_CLIP
                    | FLAG_SOURCE_IN_USE
                    | FLAG_TARGET_IN_USE
                    | FLAG_TARGET_AVAILABLE;
                assert_eq!(rd_u64(&p0, 0x00), expected_base);
                assert_eq!(
                    rd_u64(&p1, 0x00),
                    expected_base | FLAG_TARGET_FORCED_AVAILABILITY_BOOT
                );
                assert_eq!(rd_u64(&p0, 0x08), 0);
                assert_eq!(rd_u64(&p0, 0x10), luid);
                assert_eq!((rd_u32(&p0, 0x18), rd_u32(&p0, 0x1C)), (0, 0));
                assert_eq!((rd_u32(&p1, 0x18), rd_u32(&p1, 0x1C)), (1, 1));
                assert_eq!((rd_u32(&p0, 0x58), rd_u32(&p0, 0x5C)), (1920, 1080));
                assert_eq!((rd_u32(&p1, 0x58), rd_u32(&p1, 0x5C)), (2560, 1440));
                assert_eq!((rd_i32(&p0, 0x74), rd_i32(&p0, 0x78)), (0, 0));
                // Cocoa aligns the bottom edges, so the taller screen starts above y=0.
                assert_eq!((rd_i32(&p1, 0x74), rd_i32(&p1, 0x78)), (1920, -360));
                assert_eq!(rd_u32(&p0, 0x54), 0x8000_0000);
                assert_eq!(
                    rd_u32(&p1, 0x54),
                    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL
                );
                assert_eq!(rd_u32(&p0, 0x9C), 0);
                assert_eq!(rd_u32(&p1, 0x9C), 1);
                // QDC_DATABASE_CURRENT leaves totalSize (0x40..0x48) zeroed.
                assert_eq!((rd_u32(&p0, 0x40), rd_u32(&p0, 0x44)), (0, 0));

                // Token carries the three genuine gdi32 counters + zeroed 16-byte GUID.
                let live_counters = display_state_counters();
                let mut raw_tok = [0u8; STATE_TOKEN_SIZE];
                raw_tok.copy_from_slice(&tok2.0[..STATE_TOKEN_SIZE]);
                assert_eq!(token_counters(&raw_tok), live_counters);
                assert_eq!(&raw_tok[12..28], &[0u8; 16]);

                // Active-path query fills totalSize and requires out_topology_id == NULL.
                let mut count_act = 2u32;
                let mut active_buf = AlignedPathBuf([0u8; PATH_INFO_INTERNAL_SIZE * 2]);
                assert_eq!(
                    query_config2(
                        QDC_ONLY_ACTIVE_PATHS,
                        &mut count_act,
                        active_buf.0.as_mut_ptr(),
                        null_mut(),
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
                let mut a0 = [0u8; PATH_INFO_INTERNAL_SIZE];
                a0.copy_from_slice(&active_buf.0[..PATH_INFO_INTERNAL_SIZE]);
                assert_eq!((rd_u32(&a0, 0x40), rd_u32(&a0, 0x44)), (1920, 1080));

                // Multi-monitor SetDisplayConfig2 validation: EXTEND succeeds, INTERNAL fails,
                // masked 2-path config validates, partial coverage & overlapping rects fail.
                assert_eq!(
                    set_config2(
                        0,
                        null(),
                        SDC_VALIDATE | SDC_TOPOLOGY_EXTEND,
                        tok2.0.as_ptr(),
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(
                    set_config2(
                        0,
                        null(),
                        SDC_VALIDATE | SDC_TOPOLOGY_INTERNAL,
                        tok2.0.as_ptr(),
                        null_mut(),
                    ),
                    ERROR_BAD_CONFIGURATION
                );
                let mut m0 = p0;
                let mut m1 = p1;
                wr_u64(&mut m0, 0x00, rd_u64(&p0, 0x00) & ALLOWED_INPUT_FLAGS);
                wr_u64(&mut m1, 0x00, rd_u64(&p1, 0x00) & ALLOWED_INPUT_FLAGS);
                let mut two_valid = AlignedPathBuf([0u8; PATH_INFO_INTERNAL_SIZE * 2]);
                two_valid.0[..PATH_INFO_INTERNAL_SIZE].copy_from_slice(&m0);
                two_valid.0[PATH_INFO_INTERNAL_SIZE..].copy_from_slice(&m1);
                assert_eq!(
                    set_config2(
                        2,
                        two_valid.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_VIRTUAL_MODE_AWARE,
                        tok2.0.as_ptr(),
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(
                    set_config2(
                        1,
                        two_valid.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_VIRTUAL_MODE_AWARE,
                        tok2.0.as_ptr(),
                        null_mut(),
                    ),
                    ERROR_BAD_CONFIGURATION
                );
                let mut overlap = AlignedPathBuf(two_valid.0);
                overlap.0[PATH_INFO_INTERNAL_SIZE + 0x74..PATH_INFO_INTERNAL_SIZE + 0x78]
                    .copy_from_slice(&1000i32.to_le_bytes());
                assert_eq!(
                    set_config2(
                        2,
                        overlap.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_VIRTUAL_MODE_AWARE,
                        tok2.0.as_ptr(),
                        null_mut(),
                    ),
                    ERROR_BAD_CONFIGURATION
                );

                let mut clone = [m0, m1];
                wr_u32(&mut clone[1], 0x9c, 0);
                let bad_mode = Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
                assert_eq!(
                    validate_supplied_paths(&clone, SDC_USE_SUPPLIED_DISPLAY_CONFIG),
                    bad_mode
                );
                let mut reversed = [m1, m0];
                for path in &mut reversed {
                    let mask = rd_u64(path, 0) & ALLOWED_TOPOLOGY_SUPPLIED_FLAGS;
                    wr_u64(path, 0, mask);
                }
                let unordered = SDC_TOPOLOGY_SUPPLIED | SDC_ALLOW_PATH_ORDER_CHANGES;
                assert_eq!(
                    validate_supplied_paths(&reversed, SDC_TOPOLOGY_SUPPLIED),
                    bad_mode
                );
                assert_eq!(validate_supplied_paths(&reversed, unordered), Ok(()));
                wr_u64(&mut reversed[0], 8, FLAG_POSITION);
                assert_eq!(
                    validate_supplied_paths(&reversed, unordered),
                    Err(STATUS_INVALID_PARAMETER)
                );
                wr_u64(&mut reversed[0], 8, 0);
                wr_u32(&mut reversed[0], 0x9c, 0);
                assert_eq!(validate_supplied_paths(&reversed, unordered), bad_mode);
                // Restore boot persistence.
                persist_pkt[5] = 0;
                assert_eq!(monitor::DisplayConfigSetDeviceInfo(persist_pkt.as_ptr()), 0);
            });
        });
    }

    #[test]
    fn set_config2_validates_supplied_paths_topology_and_genuine_state_token() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let displays = display::build_displays(
            &[screen(
                9201,
                0.0,
                0.0,
                1920.0,
                1080.0,
                "Built-in Retina Display",
            )],
            28.0,
            true,
        );
        display::with_test_displays(displays, || {
            crate::macos::with_single_surface_mode(false, || unsafe {
                let mut path_buf = AlignedPathBuf([0u8; PATH_INFO_INTERNAL_SIZE]);
                let mut count = 1u32;
                let mut topo = 0u32;
                let mut tok = AlignedTokenBuf([0u8; STATE_TOKEN_SIZE + 8]);

                assert_eq!(
                    query_config2(
                        QDC_DATABASE_CURRENT | QDC_VIRTUAL_MODE_AWARE,
                        &mut count,
                        path_buf.0.as_mut_ptr(),
                        &mut topo,
                        tok.0.as_mut_ptr(),
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(topo, DISPLAYCONFIG_TOPOLOGY_INTERNAL);

                // Unmasked QueryDisplayConfig2 flags contain read-only status/effective-scaling
                // bits (42, 56, 61, 62), so retail DrvSetDisplayConfigValidateParams rejects them.
                assert_eq!(
                    set_config2(
                        1,
                        path_buf.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_VIRTUAL_MODE_AWARE,
                        tok.0.as_ptr(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );

                // Mask to ALLOWED_INPUT_FLAGS -> real consumer validation succeeds with live token.
                let mut valid_path = AlignedPathBuf(path_buf.0);
                let masked_flags = rd_u64(&valid_path.0, 0x00) & ALLOWED_INPUT_FLAGS;
                wr_u64(&mut valid_path.0, 0x00, masked_flags);
                assert_eq!(
                    set_config2(
                        1,
                        valid_path.0.as_ptr(),
                        SDC_VALIDATE
                            | SDC_USE_SUPPLIED_DISPLAY_CONFIG
                            | SDC_VIRTUAL_MODE_AWARE
                            | SDC_VIRTUAL_REFRESH_RATE_AWARE,
                        tok.0.as_ptr(),
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );

                // Supported alternate mode (1280x720) validates cleanly; bogus mode (1291x720)
                // returns ERROR_BAD_CONFIGURATION (1610).
                let mut alt_path = AlignedPathBuf(valid_path.0);
                wr_u64(&mut alt_path.0, 0x20, 1280 * 720 * 60);
                wr_u32(&mut alt_path.0, 0x28, 720 * 60);
                wr_u32(&mut alt_path.0, 0x38, 1280);
                wr_u32(&mut alt_path.0, 0x3C, 720);
                wr_u32(&mut alt_path.0, 0x40, 1280);
                wr_u32(&mut alt_path.0, 0x44, 720);
                wr_u32(&mut alt_path.0, 0x58, 1280);
                wr_u32(&mut alt_path.0, 0x5C, 720);
                wr_u32(&mut alt_path.0, 0x7C, 1280);
                wr_u32(&mut alt_path.0, 0x80, 720);
                wr_i32(&mut alt_path.0, 0x94, 1280);
                wr_i32(&mut alt_path.0, 0x98, 720);
                assert_eq!(
                    set_config2(
                        1,
                        alt_path.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_VIRTUAL_MODE_AWARE,
                        tok.0.as_ptr(),
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
                // Validation must never mutate active display geometry.
                assert_eq!(monitor::primary_rect().width(), 1920);

                // Mismatched target size fails without SDC_ALLOW_CHANGES and passes with it.
                let mut mismatch = AlignedPathBuf(alt_path.0);
                wr_u32(&mut mismatch.0, 0x38, 1920);
                wr_u32(&mut mismatch.0, 0x3C, 1080);
                wr_u32(&mut mismatch.0, 0x40, 1920);
                wr_u32(&mut mismatch.0, 0x44, 1080);
                assert_eq!(
                    set_config2(
                        1,
                        mismatch.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        null(),
                        null_mut(),
                    ),
                    ERROR_BAD_CONFIGURATION
                );
                assert_eq!(
                    set_config2(
                        1,
                        mismatch.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );

                let relaxed = SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES;
                let bad_mode = Err(STATUS_GRAPHICS_NO_RECOMMENDED_FUNCTIONAL_VIDPN);
                wr_u64(&mut mismatch.0, 8, FLAG_TARGET_ACTIVE_TOTAL);
                assert_eq!(validate_supplied_paths(&[mismatch.0], relaxed), bad_mode);
                for (field, offset, value) in [
                    (FLAG_TARGET_VSYNC, 0x30, 999),
                    (FLAG_CONTENT_SIZE, 0x7c, 400),
                    (FLAG_VIRTUAL_REFRESH, 0xd4, 2),
                    (FLAG_TARGET_SIGNAL_EXT, 0x28, 1234),
                ] {
                    let mut pinned = valid_path.0;
                    wr_u64(&mut pinned, 8, field);
                    wr_u32(&mut pinned, offset, value);
                    assert_eq!(validate_supplied_paths(&[pinned], relaxed), bad_mode);
                }
                let mut wire = valid_path.0;
                wr_u64(&mut wire, 0, masked_flags | FLAG_WIRE_FORMAT);
                wr_u32(&mut wire, 0xb4, 8);
                assert_eq!(validate_supplied_paths(&[wire], relaxed), Ok(()));
                wr_u32(&mut wire, 0xb8, 12);
                assert_eq!(validate_supplied_paths(&[wire], relaxed), bad_mode);
                wr_u32(&mut wire, 0xb8, 999);
                assert_eq!(
                    validate_supplied_paths(&[wire], relaxed),
                    Err(STATUS_INVALID_PARAMETER)
                );
                for skip in [0, FLAG_SKIP_CLIP_VALIDATE] {
                    let mut clip = valid_path.0;
                    wr_u64(&mut clip, 0, masked_flags | FLAG_DESKTOP_IMAGE_CLIP | skip);
                    wr_u32(&mut clip, 0x8c, 1);
                    assert_eq!(validate_supplied_paths(&[clip], relaxed), bad_mode);
                }
                // Unsupported resolution returns ERROR_BAD_CONFIGURATION (1610).
                let mut bogus = AlignedPathBuf(alt_path.0);
                wr_u32(&mut bogus.0, 0x38, 1291);
                wr_u32(&mut bogus.0, 0x40, 1291);
                wr_u32(&mut bogus.0, 0x58, 1291);
                wr_u32(&mut bogus.0, 0x7C, 1291);
                wr_i32(&mut bogus.0, 0x94, 1291);
                assert_eq!(
                    set_config2(
                        1,
                        bogus.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                        null(),
                        null_mut(),
                    ),
                    ERROR_BAD_CONFIGURATION
                );

                // SDC_TOPOLOGY_INTERNAL validates; SDC_TOPOLOGY_CLONE / EXTERNAL fail with 1610.
                assert_eq!(
                    set_config2(
                        0,
                        null(),
                        SDC_VALIDATE | SDC_TOPOLOGY_INTERNAL,
                        tok.0.as_ptr(),
                        null_mut()
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(
                    set_config2(
                        0,
                        null(),
                        SDC_VALIDATE | SDC_TOPOLOGY_CLONE,
                        tok.0.as_ptr(),
                        null_mut()
                    ),
                    ERROR_BAD_CONFIGURATION
                );
                assert_eq!(
                    set_config2(
                        0,
                        null(),
                        SDC_VALIDATE | SDC_TOPOLOGY_EXTERNAL,
                        tok.0.as_ptr(),
                        null_mut()
                    ),
                    ERROR_BAD_CONFIGURATION
                );

                // SDC_TOPOLOGY_SUPPLIED enforces 0x800C_F000_0000_0000 flag mask.
                let mut topo_path = AlignedPathBuf(valid_path.0);
                assert_eq!(
                    set_config2(
                        1,
                        topo_path.0.as_ptr(),
                        SDC_VALIDATE | SDC_TOPOLOGY_SUPPLIED,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                let flags = rd_u64(&topo_path.0, 0x00) & ALLOWED_TOPOLOGY_SUPPLIED_FLAGS;
                wr_u64(&mut topo_path.0, 0x00, flags);
                assert_eq!(
                    set_config2(
                        1,
                        topo_path.0.as_ptr(),
                        SDC_VALIDATE | SDC_TOPOLOGY_SUPPLIED | SDC_ALLOW_PATH_ORDER_CHANGES,
                        tok.0.as_ptr(),
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );

                // Mutate live monitor state via public SetDisplayConfig (1920x1080 -> 1280x720)
                // and check that the guest settings counter advances.
                let mut np = 1u32;
                let mut nm = 2u32;
                let mut pub_p = [0u8; PUBLIC_PATH_INFO_SIZE];
                let mut pub_m = [0u8; PUBLIC_MODE_INFO_SIZE * 2];
                assert_eq!(
                    monitor::QueryDisplayConfig(
                        QDC_ONLY_ACTIVE_PATHS,
                        &mut np,
                        pub_p.as_mut_ptr(),
                        &mut nm,
                        pub_m.as_mut_ptr(),
                        null_mut(),
                    ),
                    0
                );
                pub_p[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
                pub_m[16..20].copy_from_slice(&1280u32.to_le_bytes());
                pub_m[20..24].copy_from_slice(&720u32.to_le_bytes());
                assert_eq!(
                    monitor::SetDisplayConfig(
                        np,
                        pub_p.as_ptr(),
                        1,
                        pub_m.as_ptr(),
                        SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                    ),
                    0
                );

                assert_ne!(
                    display_state_counters()[0],
                    u32::from_le_bytes(tok.0[..4].try_into().unwrap())
                );
                assert_eq!(
                    set_config2(
                        1,
                        alt_path.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        tok.0.as_ptr(),
                        null_mut(),
                    ),
                    ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY
                );
                assert_eq!(
                    crate::teb::last_status(),
                    STATUS_GRAPHICS_STALE_VIDPN_TOPOLOGY as u32
                );

                // Sentinel token (0xFFFF_FFFF x3) bypasses state check per DrvNeedDisplayStateCheck.
                let mut sentinel_tok = AlignedTokenBuf([0u8; STATE_TOKEN_SIZE + 8]);
                sentinel_tok.0[0..12].fill(0xFF);
                assert_eq!(
                    set_config2(
                        1,
                        alt_path.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        sentinel_tok.0.as_ptr(),
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );

                // Restore display database state.
                assert_eq!(
                    monitor::SetDisplayConfig(
                        0,
                        null(),
                        0,
                        null(),
                        SDC_TOPOLOGY_INTERNAL | SDC_APPLY,
                    ),
                    0
                );
            });
        });
    }

    #[test]
    fn refresh_only_public_change_invalidates_private_display_token() {
        let _serial = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let mut panel = screen(9202, 0.0, 0.0, 1920.0, 1080.0, "Built-in Retina Display");
        panel.refresh_hz = 120;
        // Desktop mode lists only include advertised refresh rates.
        let available = display::ScreenModes {
            refresh_rational: Some((120, 1)),
            native_modes: [60, 120].map(|refresh_num| display::DisplayMode {
                width: 1920, height: 1080, refresh_num, refresh_den: 1,
            }).to_vec(),
        };
        let displays = display::build_displays_with_modes(&[panel], &[available], 28.0, true);
        display::with_test_displays(displays, || {
            crate::macos::with_single_surface_mode(false, || unsafe {
                let mut token = AlignedTokenBuf([0; STATE_TOKEN_SIZE + 8]);
                let mut path = AlignedPathBuf([0; PATH_INFO_INTERNAL_SIZE]);
                let mut count = 1;
                assert_eq!(query_config2(
                    QDC_ONLY_ACTIVE_PATHS, &mut count, path.0.as_mut_ptr(),
                    null_mut(), token.0.as_mut_ptr(),
                ), 0);
                let mut public = [0; PUBLIC_PATH_INFO_SIZE];
                let mut modes = [0; PUBLIC_MODE_INFO_SIZE * 2];
                let mut mode_count = 2;
                assert_eq!(monitor::QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS, &mut count, public.as_mut_ptr(),
                    &mut mode_count, modes.as_mut_ptr(), null_mut(),
                ), 0);
                let before = monitor::guest_monitors(false);
                assert_eq!(before[0].refresh_hz, 120);
                public[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
                public[48..52].copy_from_slice(&60u32.to_le_bytes());
                public[52..56].copy_from_slice(&1u32.to_le_bytes());
                assert_eq!(monitor::SetDisplayConfig(
                    1, public.as_ptr(), 1, modes.as_ptr(),
                    SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                ), 0);
                let after = monitor::guest_monitors(false);
                assert_eq!(after[0].rect, before[0].rect);
                assert_eq!(after[0].refresh_hz, 60);
                assert_ne!(
                    display_state_counters()[0],
                    u32::from_le_bytes(token.0[..4].try_into().unwrap())
                );
                assert_eq!(set_config2(
                    0, null(), SDC_VALIDATE | SDC_TOPOLOGY_INTERNAL,
                    token.0.as_ptr(), null_mut(),
                ), ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY);
                assert_eq!(monitor::SetDisplayConfig(
                    0, null(), 0, null(), SDC_TOPOLOGY_INTERNAL | SDC_APPLY,
                ), 0);
            });
        });
    }

    #[test]
    fn config2_negative_probes_flags_apply_and_broker_rejection() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let displays = display::build_displays(
            &[screen(9301, 0.0, 0.0, 1920.0, 1080.0, "External Monitor")],
            28.0,
            true,
        );
        display::with_test_displays(displays, || {
            crate::macos::with_single_surface_mode(false, || unsafe {
                let mut path_buf = AlignedPathBuf([0u8; PATH_INFO_INTERNAL_SIZE + 8]);
                let mut count = 1u32;
                let mut topo = 0u32;
                let mut tok = AlignedTokenBuf([0u8; STATE_TOKEN_SIZE + 8]);

                // QueryDisplayConfig2 invalid flags & topology-pointer rules.
                assert_eq!(
                    query_config2(
                        0,
                        &mut count,
                        path_buf.0.as_mut_ptr(),
                        null_mut(),
                        null_mut()
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    query_config2(
                        3,
                        &mut count,
                        path_buf.0.as_mut_ptr(),
                        null_mut(),
                        null_mut()
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    query_config2(
                        QDC_ONLY_ACTIVE_PATHS | 0x80,
                        &mut count,
                        path_buf.0.as_mut_ptr(),
                        null_mut(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    query_config2(
                        QDC_ONLY_ACTIVE_PATHS,
                        &mut count,
                        path_buf.0.as_mut_ptr(),
                        &mut topo,
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );

                // Probe failures set TEB.LastErrorValue = ERROR_NOACCESS and return ERROR_INVALID_PARAMETER.
                crate::teb::set_last_error(0);
                assert_eq!(
                    query_config2(
                        QDC_ONLY_ACTIVE_PATHS,
                        null_mut(),
                        path_buf.0.as_mut_ptr(),
                        null_mut(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

                crate::teb::set_last_error(0);
                assert_eq!(
                    query_config2(
                        QDC_ONLY_ACTIVE_PATHS,
                        &mut count,
                        path_buf.0.as_mut_ptr().add(1), // misaligned
                        null_mut(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

                crate::teb::set_last_error(0);
                assert_eq!(
                    query_config2(
                        QDC_DATABASE_CURRENT,
                        &mut count,
                        path_buf.0.as_mut_ptr(),
                        null_mut(), // null required topology pointer
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

                crate::teb::set_last_error(0);
                assert_eq!(
                    query_config2(
                        QDC_ONLY_ACTIVE_PATHS,
                        &mut count,
                        path_buf.0.as_mut_ptr(),
                        null_mut(),
                        tok.0.as_mut_ptr().add(1), // misaligned token
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

                // Query a valid single path for SetDisplayConfig2 negative/apply/broker checks.
                assert_eq!(
                    query_config2(
                        QDC_DATABASE_CURRENT,
                        &mut count,
                        path_buf.0.as_mut_ptr(),
                        &mut topo,
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(topo, DISPLAYCONFIG_TOPOLOGY_EXTERNAL);
                let mut valid = AlignedPathBuf([0u8; PATH_INFO_INTERNAL_SIZE]);
                valid
                    .0
                    .copy_from_slice(&path_buf.0[..PATH_INFO_INTERNAL_SIZE]);
                let masked = rd_u64(&valid.0, 0x00) & ALLOWED_INPUT_FLAGS;
                wr_u64(&mut valid.0, 0x00, masked);

                // SetDisplayConfig2 probe failures & bounds.
                assert_eq!(
                    set_config2(
                        MAX_PATH_COUNT + 1,
                        valid.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                crate::teb::set_last_error(0);
                assert_eq!(
                    set_config2(
                        1,
                        path_buf.0.as_ptr().add(1), // misaligned
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

                crate::teb::set_last_error(0);
                assert_eq!(
                    set_config2(
                        1,
                        valid.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        tok.0.as_ptr().add(1), // misaligned token
                        null_mut(),
                    ),
                    ERROR_GRAPHICS_STALE_VIDPN_TOPOLOGY
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

                // Inactive-only paths array filters to 0 active entries -> ERROR_INVALID_PARAMETER.
                let mut inactive = AlignedPathBuf(valid.0);
                wr_u64(&mut inactive.0, 0x00, masked & !FLAG_ACTIVE);
                assert_eq!(
                    set_config2(
                        1,
                        inactive.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );

                // Invalid flag combos: both VALIDATE & APPLY, NO_OPTIMIZATION with VALIDATE, etc.
                assert_eq!(
                    set_config2(
                        1,
                        valid.0.as_ptr(),
                        SDC_VALIDATE | SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    set_config2(
                        1,
                        valid.0.as_ptr(),
                        SDC_VALIDATE | SDC_NO_OPTIMIZATION | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );

                // Broker parity mismatch -> ERROR_INVALID_PARAMETER; valid brokered -> ERROR_NOT_SUPPORTED.
                assert_eq!(
                    set_config2(
                        1,
                        valid.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_INTERNAL_BROKER,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    set_config2(
                        1,
                        valid.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        null(),
                        1usize as HANDLE,
                    ),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    set_config2(
                        1,
                        valid.0.as_ptr(),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_INTERNAL_BROKER,
                        null(),
                        1usize as HANDLE,
                    ),
                    err::ERROR_NOT_SUPPORTED
                );

                // Valid SDC_APPLY (non-broker) is honestly rejected with ERROR_NOT_SUPPORTED.
                assert_eq!(
                    set_config2(
                        1,
                        valid.0.as_ptr(),
                        SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_NOT_SUPPORTED
                );
                assert_eq!(
                    set_config2(
                        0,
                        null(),
                        SDC_APPLY | SDC_TOPOLOGY_EXTERNAL,
                        null(),
                        null_mut(),
                    ),
                    err::ERROR_NOT_SUPPORTED
                );

                // Virtual-resolution toggle reflects live in query_config2 and rejects clip in set_config2.
                let luid = monitor::ccd_adapter_luid();
                let mut set_virt = [
                    DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION,
                    24u32,
                    luid as u32,
                    (luid >> 32) as u32,
                    0u32,
                    1u32,
                ];
                assert_eq!(monitor::DisplayConfigSetDeviceInfo(set_virt.as_ptr()), 0);
                let mut q_no_virt = AlignedPathBuf([0u8; PATH_INFO_INTERNAL_SIZE]);
                let mut c1 = 1u32;
                assert_eq!(
                    query_config2(
                        QDC_ONLY_ACTIVE_PATHS,
                        &mut c1,
                        q_no_virt.0.as_mut_ptr(),
                        null_mut(),
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(rd_u64(&q_no_virt.0, 0x00) & FLAG_DESKTOP_IMAGE_CLIP, 0);
                assert_eq!(q_no_virt.0[0x65], 0);
                set_virt[5] = 0;
                assert_eq!(monitor::DisplayConfigSetDeviceInfo(set_virt.as_ptr()), 0);
            });
        });
    }
}
