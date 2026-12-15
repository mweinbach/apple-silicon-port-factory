//! Guest-local WDDM display enumeration and display-child polling syscalls
//! (`win32u.dll`).
//!
//! # Exports (2)
//! - `NtGdiDdDDIDDisplayEnum(p: *mut u8) -> NTSTATUS`
//!   (`D3DKMT_DDISPLAY_ENUM`, 0x20 B read/write header; 0x238 B adapter records;
//!   0x440 B target records)
//! - `NtGdiDdDDIPollDisplayChildren(p: *const u8) -> NTSTATUS`
//!   (`D3DKMT_POLLDISPLAYCHILDREN`, 0x08 B read-only packet)
//!
//! # Primary factual ABI & behavior evidence (read-only static PE/PDB inspection)
//! Verified against retail Windows 11 `10.0.26100.863` AMD64 `dxgkrnl.sys`
//! (`ImageBase 0x1c0000000`, PDB GUID `5A51567343DA9DFE1538E9982F81A38A`) and
//! `win32u.dll` (`10.0.26100.863`, PDB GUID `D6780218E958FD900CE953D6372E2FA3`):
//! - `win32u!NtGdiDdDDIDDisplayEnum` (RVA `0x4c30`, SSN `0x11ce`) ->
//!   `dxgkrnl!DxgkDDisplayEnum` (`0x2a2570`) -> `DxgkDDisplayEnumInternal`
//!   (`0x2a2590..0x2a2b29`) -> `DxgkDDisplayEnumCore` (`0x2a2bc8..0x2a2c4c`) ->
//!   adapter callback (`0x61890` -> `0x1751dc..0x175add`):
//!   - Nonprivileged (no token/admin/DWM check).
//!   - Captures 0x20 B from user `p` (`RtlCopyVolatileMemory`, unaligned):
//!     `+0x00` `NumAdaptersOut: u32`, `+0x04` `NumAdaptersIn: u32`,
//!     `+0x08` `pAdapters: *mut u8`, `+0x10` `NumTargetsOut: u32`,
//!     `+0x14` `NumTargetsIn: u32`, `+0x18` `pTargets: *mut u8`.
//!   - Calls `ProbeForWrite(pAdapters, NumAdaptersIn * 0x238, 4)` (`0x2a261b`)
//!     and `ProbeForWrite(pTargets, NumTargetsIn * 0x440, 4)` (`0x2a263a`);
//!     any probe/copy fault returns `STATUS_INVALID_PARAMETER` (`0xc000_000d`).
//!   - Enumerates active display-capable adapters (`0x17523f`: display core
//!     present) and their VidPn targets (`0x175541..0x175a85`):
//!     - Adapter record (`0x238` B): `+0x000` `AdapterLuid` (`u64`), `+0x008`
//!       `PairedRenderAdapterLuid` (`u64`), `+0x010` `DeviceName` (`[u16; 260]`,
//!       `FDO+0xb20` display-adapter interface path), `+0x218` `DriverVersion`
//!       (`u32`, `DXGADAPTER+0xbb4`), `+0x21c` `NumVidPnSources` (`u32`),
//!       `+0x220` `VendorId`, `+0x224` `DeviceId`, `+0x228` `SubVendorId`,
//!       `+0x22c` `SubSystemId`, `+0x230` `RevisionId` (proven from PCI config
//!       header loads in `DpiAddDevice` `0x2221c1..0x2221f2` via `DpiGetAdapterInfo`
//!       `0x21de32..0x21de6d`), `+0x234` `Flags` (`u32`).
//!     - Target record (`0x440` B): `+0x000` `AdapterLuid` (`u64`), `+0x008`
//!       `VidPnTargetId` (`u32`), `+0x00c` `MonitorId` (`[u16; 260]`),
//!       `+0x214` `MonitorDevicePath` (`[u16; 260]`, `GUID_DEVINTERFACE_MONITOR`
//!       with `\\?\` prefix at `0x1758df`), `+0x41c` `UsageClass` (`u32`),
//!       `+0x420` `MonitorType` (`u32`, `1` = Regular), `+0x424` `ParentTargetId`
//!       (`0xffff_ffff`), `+0x428` `JoinedTargetId` (`0xffff_ffff`), `+0x42c`
//!       `ConnectionId` (`u32`, `s_TargetConnectionId` at `0x8d52e`/`0x8d65d`),
//!       `+0x430` `HpdAwareness` (`u32`), `+0x434` `NativeOrientation` (`u32`),
//!       `+0x438` `PhysicalOrientation` (`u32`), `+0x43c` `Flags` (`u32`: bit 0
//!       `IsConnected`, bits 1..2 `!_IsVirtualModeSupportDisabled` at `0x175603`).
//!   - Always writes the updated 0x20 B header (`NumAdaptersOut`, `NumTargetsOut`)
//!     back to user `p` (`0x2a27c1..0x2a27ce`). Returns `STATUS_BUFFER_TOO_SMALL`
//!     (`0xc000_0023`) without writing either array if `NumAdaptersIn < NumAdaptersOut`
//!     or `NumTargetsIn < NumTargetsOut`; otherwise copies the populated adapter
//!     and target arrays and returns `STATUS_SUCCESS`.
//! - `win32u!NtGdiDdDDIPollDisplayChildren` (RVA `0x56d0`, SSN `0x1223`) ->
//!   `dxgkrnl!DxgkPollDisplayChildren` (`0x3d2a80`) ->
//!   `DxgkPollDisplayChildrenInternal` (`0x3d2aa0..0x3d2db6`) ->
//!   `DXGGLOBAL::PollDisplayChildrenAll` (`0x3d2dbc..0x3d3946`) /
//!   `PollDisplayChildrenForAdapter` (`0x3d3b00..0x3d3ffb`) ->
//!   `DpiPollDisplayChildren` (`0x3d394c..0x3d3af9`) ->
//!   `DpiFdoInvalidateChildRelations` (`0x34c860..0x34cad0`):
//!   - Nonprivileged (no token/admin check).
//!   - Captures 8 B (`hAdapter: u32` at `+0x00`, `Flags: u32` at `+0x04`).
//!   - If `Flags >= 0x20`, masks `Flags &= 0x1` (`NonDestructiveOnly`, `0x3d2c70..0x3d2c78`).
//!   - Computes `dpiFlags` (`0x3d2c80..0x3d2c96`) and throttle `poll_level`
//!     (`0x34c8dd..0x34c8f4`): `NonDestructiveOnly` -> `-1` (`1` with
//!     `PollInterruptible`), destructive -> `4` (`6` with `PollInterruptible`).
//!   - If `PollAllAdapters` (`0x08`) is set: requires `hAdapter == 0`
//!     (`STATUS_INVALID_PARAMETER` otherwise, `0x3d2c9e..0x3d2cc4`), polls all
//!     active display adapters, and suppresses positive `0x401e_0439` via
//!     `cmovsl` (`0x3d310c..0x3d310e`).
//!   - Otherwise resolves `hAdapter` via `DXGADAPTERBYHANDLE`, enforces the
//!     per-adapter 1-second (`0x989680` * 100ns) poll-level watermark in
//!     `DpiFdoInvalidateChildRelations` (`0x34c8f4..0x34c93b`), returning
//!     `STATUS_GRAPHICS_POLLING_TOO_FREQUENTLY` (`0x401e_0439`) when repeated
//!     within 1 s at `poll_level <= last_poll_level`, or performing a live child
//!     reconciliation and returning `STATUS_SUCCESS`.
//! - `NtGdiDdDDIInvalidateActiveVidPn` is intentionally NOT implemented here:
//!   in retail Windows 11 `10.0.26100.863` `dxgkrnl.sys` (`DxgkInvalidateActiveVidPn`
//!   RVA `0x1b7290`, `win32u.dll` RVA `0x5290` SSN `0x1201`), RVA `0x1b74b9..0x1b74df`
//!   unconditionally rejects every adapter with `DXGADAPTER::m_DriverVersion > 1000`
//!   (`KMT_DRIVERVERSION_WDDM_1_0`) with `STATUS_INVALID_PARAMETER`, and its sole
//!   Vista WDDM 1.0 positive path (`0x1b7750 -> DmmInvalidateActiveVidPn 0x240718 ->
//!   VIDPN_MGR::RecommendFunctionalVidPn 0x40368c -> ADAPTER_DISPLAY::DdiRecommendFunctionalVidPn
//!   0x403a38 -> VIDPN_MGR::CommitVidPnViaSDC 0x23ec30`) requires a WDDM 1.0 KMD
//!   miniport callback interpreting opaque vendor `pPrivateDriverData`.
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export names.
//!
//! # Real existing guest display integration & documented limits
//! - Enumerates the live guest DXGI adapter (`dxgi::adapter_luid`,
//!   `setupapi::primary_display_adapter`) and live guest monitors
//!   (`monitor::guest_monitors`, including the active CCD configuration).
//! - Queries live monitor interface paths (`DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME`)
//!   and virtual-resolution state (`DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION`)
//!   from `user32::monitor`, so `DisplayConfigSetDeviceInfo` virtual-resolution
//!   transactions are immediately visible in `NtGdiDdDDIDDisplayEnum`.
//! - `NtGdiDdDDIPollDisplayChildren` reconciles live guest monitors, updates
//!   per-target `ConnectionId` on topology changes observed by
//!   `macos::display::display_topology_changed`, and enforces the retail 1-second
//!   poll-level throttle without mutating host displays or calling privileged APIs.

use super::*;
use crate::kernel32::memory;
use crate::macos::display::{self, Monitor};
use crate::misc::setupapi;
use crate::user32::monitor;
use std::time::{Duration, Instant};

const BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as i32;
const POLLING_TOO_FREQUENTLY: NTSTATUS = 0x401e_0439u32 as i32;

const DDISPLAY_ENUM_SIZE: usize = 0x20;
const DDISPLAY_ADAPTER_INFO_SIZE: usize = 0x238;
const DDISPLAY_TARGET_INFO_SIZE: usize = 0x440;
const POLL_DISPLAY_CHILDREN_SIZE: usize = 0x08;

const MAX_PATH_CHARS: usize = 260;
const MAX_TRACKED_TARGETS: usize = 64;
const MAX_TRACKED_ADAPTERS: usize = 16;

// D3DKMT_DRIVERVERSION: KMT_DRIVERVERSION_WDDM_3_2 = 3200 (0xC80), matching
// dxgi::UMD_DRIVER_VERSION_STR ("32.0.15.4000") and dxgkrnl 0x7e728.
const KMT_DRIVERVERSION_WDDM_3_2: u32 = 3200;

// Adapter flags (+0x234 in 0x238 B record, dxgkrnl 0x175363..0x1754f4):
//   bit 0: virtual-mode source hash supported (ADAPTER_DISPLAY+0x122)
//   bit 1: virtual-mode display supported (ADAPTER_DISPLAY+0x121)
//   bit 2: virtual-mode display capable (set when bits 0 & 1 are set)
//   bit 3: POST display adapter (DXGADAPTER+0x1b4 bit 0)
const DDISPLAY_ADAPTER_FLAGS_DEFAULT: u32 = 0x0F;

// Target flags (+0x43c in 0x440 B record, dxgkrnl 0x175719..0x175a1c):
//   bit 0: IsConnected (m_pMonitor != NULL)
//   bit 1: virtual-mode support enabled (!r15b)
//   bit 2: virtual-mode display enabled (!dil)
const DDISPLAY_TARGET_FLAG_CONNECTED: u32 = 1 << 0;
const DDISPLAY_TARGET_FLAG_VIRTUAL_MODE_MASK: u32 = (1 << 1) | (1 << 2);

const TARGET_USAGE_STANDARD: u32 = 0;
const MONITOR_TYPE_REGULAR: u32 = 1;
const TARGET_ID_NONE: u32 = 0xFFFF_FFFF;
const HPD_AWARENESS_ALWAYS_CONNECTED: u32 = 1;
const MONITOR_ORIENTATION_DEFAULT: u32 = 1;

// D3DKMT_POLLDISPLAYCHILDREN flag bits (dxgkrnl 0x3d2c70..0x3d2ce0).
const POLL_NON_DESTRUCTIVE_ONLY: u32 = 1 << 0;
const POLL_ALL_ADAPTERS: u32 = 1 << 3;
const POLL_INTERRUPTIBLE: u32 = 1 << 4;
const POLL_THROTTLE_WINDOW: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
struct PollWatermark {
    last_level: i32,
    last_poll: Instant,
}

struct ChildrenState {
    next_connection_id: u32,
    last_monitors: Vec<Monitor>,
    connection_ids: HashMap<u32, u32>,
    poll_watermarks: HashMap<u64, PollWatermark>,
}

impl Default for ChildrenState {
    fn default() -> Self {
        Self {
            next_connection_id: 1,
            last_monitors: Vec::new(),
            connection_ids: HashMap::new(),
            poll_watermarks: HashMap::new(),
        }
    }
}

impl ChildrenState {
    fn alloc_connection_id(&mut self) -> u32 {
        let id = self.next_connection_id.max(1);
        self.next_connection_id = id.wrapping_add(1).max(1);
        id
    }

    /// Reconcile live guest monitors into bounded private connection state.
    /// Returns per-target `ConnectionId` values in `live` monitor order.
    fn reconcile(&mut self, live: &[Monitor], bump_on_topology_change: bool) -> Result<Vec<u32>> {
        let bounded = &live[..live.len().min(MAX_TRACKED_TARGETS)];
        let topology_changed = !self.last_monitors.is_empty()
            && display::display_topology_changed(&self.last_monitors, bounded);

        // Prune departed monitors so the private map remains strictly bounded.
        self.connection_ids
            .retain(|id, _| bounded.iter().any(|m| m.id == *id));

        let mut out = Vec::new();
        out.try_reserve_exact(bounded.len())
            .map_err(|_| NO_MEMORY)?;

        for mon in bounded {
            let conn_id = if let Some(&existing) = self.connection_ids.get(&mon.id) {
                if bump_on_topology_change && topology_changed {
                    let bumped = self.alloc_connection_id();
                    self.connection_ids.insert(mon.id, bumped);
                    bumped
                } else {
                    existing
                }
            } else {
                self.connection_ids
                    .try_reserve(1)
                    .map_err(|_| NO_MEMORY)?;
                let fresh = self.alloc_connection_id();
                self.connection_ids.insert(mon.id, fresh);
                fresh
            };
            out.push(conn_id);
        }

        let mut snapshot = Vec::new();
        snapshot
            .try_reserve_exact(bounded.len())
            .map_err(|_| NO_MEMORY)?;
        snapshot.extend_from_slice(bounded);
        self.last_monitors = snapshot;
        Ok(out)
    }

    fn poll_adapter(
        &mut self,
        luid: u64,
        poll_level: i32,
        now: Instant,
        live: &[Monitor],
    ) -> Result<NTSTATUS> {
        if let Some(mark) = self.poll_watermarks.get(&luid) {
            if mark.last_level >= poll_level
                && now.saturating_duration_since(mark.last_poll) < POLL_THROTTLE_WINDOW
            {
                return Ok(POLLING_TOO_FREQUENTLY);
            }
        }
        self.reconcile(live, true)?;
        if self.poll_watermarks.len() >= MAX_TRACKED_ADAPTERS
            && !self.poll_watermarks.contains_key(&luid)
        {
            self.poll_watermarks.retain(|&k, _| k == luid);
        }
        self.poll_watermarks
            .try_reserve(1)
            .map_err(|_| NO_MEMORY)?;
        self.poll_watermarks.insert(
            luid,
            PollWatermark {
                last_level: poll_level,
                last_poll: now,
            },
        );
        Ok(STATUS_SUCCESS)
    }
}

fn state() -> MutexGuard<'static, ChildrenState> {
    static STATE: OnceLock<Mutex<ChildrenState>> = OnceLock::new();
    STATE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[inline]
fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

#[inline]
fn rd_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

#[inline]
fn wr_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn wr_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn write_wide_field(dst: &mut [u8], off: usize, max_chars: usize, text: &str) {
    let field_bytes = max_chars * 2;
    dst[off..off + field_bytes].fill(0);
    if max_chars <= 1 {
        return;
    }
    let mut pos = 0usize;
    for unit in text.encode_utf16() {
        if pos + 1 >= max_chars {
            break;
        }
        let byte_off = off + pos * 2;
        dst[byte_off..byte_off + 2].copy_from_slice(&unit.to_le_bytes());
        pos += 1;
    }
}

/// Probe a user-mode output array following retail `ProbeForWrite(ptr, count * elem, 4)`.
/// Zero-length arrays always pass even when `ptr` is null.
unsafe fn probe_user_array_write(ptr: *mut u8, count: u32, elem_size: usize) -> Result {
    if count == 0 {
        return Ok(());
    }
    let addr = ptr as usize;
    if addr == 0 || (addr & 3) != 0 {
        return Err(INVALID);
    }
    let bytes = (count as usize).checked_mul(elem_size).ok_or(INVALID)?;
    if !guest::valid(addr, bytes, true) {
        return Err(INVALID);
    }
    Ok(())
}

fn build_adapter_record(luid: u64, num_sources: u32) -> [u8; DDISPLAY_ADAPTER_INFO_SIZE] {
    let mut rec = [0u8; DDISPLAY_ADAPTER_INFO_SIZE];
    let info = setupapi::primary_display_adapter();
    let sub_vendor_id = (info.subsys_id >> 16) & 0xFFFF;
    let sub_system_id = info.subsys_id & 0xFFFF;

    wr_u64(&mut rec, 0x000, luid);
    wr_u64(&mut rec, 0x008, 0); // PairedRenderAdapterLuid (non-indirect adapter)
    write_wide_field(&mut rec, 0x010, MAX_PATH_CHARS, &info.interface_path);
    wr_u32(&mut rec, 0x218, KMT_DRIVERVERSION_WDDM_3_2);
    wr_u32(&mut rec, 0x21c, num_sources);
    wr_u32(&mut rec, 0x220, info.vendor_id);
    wr_u32(&mut rec, 0x224, info.device_id);
    wr_u32(&mut rec, 0x228, sub_vendor_id);
    wr_u32(&mut rec, 0x22c, sub_system_id);
    wr_u32(&mut rec, 0x230, dxgi::REVISION_APPLE);
    wr_u32(&mut rec, 0x234, DDISPLAY_ADAPTER_FLAGS_DEFAULT);
    rec
}

fn build_target_record(
    luid: u64,
    target_id: u32,
    connection_id: u32,
) -> [u8; DDISPLAY_TARGET_INFO_SIZE] {
    let mut rec = [0u8; DDISPLAY_TARGET_INFO_SIZE];
    let ccd_id = format!("APP0001_UID{}", target_id + 1);
    let device_path = monitor::monitor_interface_name(target_id as usize);
    let vm_disabled = monitor::virtual_resolution_disabled(target_id as usize);

    let mut flags = DDISPLAY_TARGET_FLAG_CONNECTED;
    if !vm_disabled {
        flags |= DDISPLAY_TARGET_FLAG_VIRTUAL_MODE_MASK;
    }

    wr_u64(&mut rec, 0x000, luid);
    wr_u32(&mut rec, 0x008, target_id);
    write_wide_field(&mut rec, 0x00c, MAX_PATH_CHARS, &ccd_id);
    write_wide_field(&mut rec, 0x214, MAX_PATH_CHARS, &device_path);
    wr_u32(&mut rec, 0x41c, TARGET_USAGE_STANDARD);
    wr_u32(&mut rec, 0x420, MONITOR_TYPE_REGULAR);
    wr_u32(&mut rec, 0x424, TARGET_ID_NONE);
    wr_u32(&mut rec, 0x428, TARGET_ID_NONE);
    wr_u32(&mut rec, 0x42c, connection_id);
    wr_u32(&mut rec, 0x430, HPD_AWARENESS_ALWAYS_CONNECTED);
    wr_u32(&mut rec, 0x434, MONITOR_ORIENTATION_DEFAULT);
    wr_u32(&mut rec, 0x438, MONITOR_ORIENTATION_DEFAULT);
    wr_u32(&mut rec, 0x43c, flags);
    rec
}

unsafe fn ddisplay_enum(p: *mut u8) -> Result {
    packet(p, DDISPLAY_ENUM_SIZE, true)?;
    let mut hdr = [0u8; DDISPLAY_ENUM_SIZE];
    memory::read_guest_io_bytes(p, &mut hdr).map_err(|_| INVALID)?;

    let num_adapters_in = rd_u32(&hdr, 0x04);
    let p_adapters = rd_u64(&hdr, 0x08) as usize as *mut u8;
    let num_targets_in = rd_u32(&hdr, 0x14);
    let p_targets = rd_u64(&hdr, 0x18) as usize as *mut u8;

    // Retail probes both user output arrays up front with 4-byte alignment
    // before performing any adapter/target enumeration (dxgkrnl 0x2a2604..0x2a2641).
    probe_user_array_write(p_adapters, num_adapters_in, DDISPLAY_ADAPTER_INFO_SIZE)?;
    probe_user_array_write(p_targets, num_targets_in, DDISPLAY_TARGET_INFO_SIZE)?;

    let luid = dxgi::adapter_luid();
    let live_monitors = monitor::guest_monitors(false);
    let bounded_monitors = &live_monitors[..live_monitors.len().min(MAX_TRACKED_TARGETS)];

    let (num_adapters_out, num_targets_out, connection_ids) =
        if luid == 0 || bounded_monitors.is_empty() {
            (0u32, 0u32, Vec::new())
        } else {
            let ids = state().reconcile(bounded_monitors, false)?;
            (1u32, bounded_monitors.len() as u32, ids)
        };

    // Retail always writes updated NumAdaptersOut (+0x00) and NumTargetsOut (+0x10)
    // back to the caller header, even on STATUS_BUFFER_TOO_SMALL (0x2a2799..0x2a27ce).
    wr_u32(&mut hdr, 0x00, num_adapters_out);
    wr_u32(&mut hdr, 0x10, num_targets_out);
    memory::write_guest_io_bytes(p, &hdr).map_err(|_| INVALID)?;

    if num_adapters_in < num_adapters_out || num_targets_in < num_targets_out {
        return Err(BUFFER_TOO_SMALL);
    }

    if num_adapters_out != 0 && !p_adapters.is_null() {
        let adapter_rec = build_adapter_record(luid, num_targets_out);
        memory::write_guest_io_bytes(p_adapters, &adapter_rec).map_err(|_| INVALID)?;
    }

    if num_targets_out != 0 && !p_targets.is_null() {
        let total_bytes = (num_targets_out as usize)
            .checked_mul(DDISPLAY_TARGET_INFO_SIZE)
            .ok_or(NO_MEMORY)?;
        let mut target_buf = Vec::new();
        target_buf
            .try_reserve_exact(total_bytes)
            .map_err(|_| NO_MEMORY)?;
        for (idx, &conn_id) in connection_ids.iter().enumerate() {
            let rec = build_target_record(luid, idx as u32, conn_id);
            target_buf.extend_from_slice(&rec);
        }
        memory::write_guest_io_bytes(p_targets, &target_buf).map_err(|_| INVALID)?;
    }

    Ok(())
}

/// Enumerates live guest display adapters and display targets
/// (`D3DKMT_DDISPLAY_ENUM`, 0x20 B).
pub unsafe extern "win64" fn NtGdiDdDDIDDisplayEnum(p: *mut u8) -> NTSTATUS {
    status(ddisplay_enum(p))
}

#[inline]
fn normalize_poll_flags(flags: u32) -> u32 {
    // Retail dxgkrnl 0x3d2c70..0x3d2c78: any bit >= 0x20 collapses flags to bit 0.
    if flags >= 0x20 {
        flags & POLL_NON_DESTRUCTIVE_ONLY
    } else {
        flags
    }
}

#[inline]
fn compute_poll_level(flags: u32) -> i32 {
    // Retail dxgkrnl 0x3d2c80..0x3d2c96 + DpiFdoInvalidateChildRelations 0x34c8dd..0x34c8f4:
    //   NonDestructiveOnly=1, PollInterruptible=0 -> dpiFlags=1 -> level = -1
    //   NonDestructiveOnly=1, PollInterruptible=1 -> dpiFlags=3 -> level =  1
    //   NonDestructiveOnly=0, PollInterruptible=0 -> dpiFlags=4 -> level =  4
    //   NonDestructiveOnly=0, PollInterruptible=1 -> dpiFlags=6 -> level =  6
    let non_destructive = (flags & POLL_NON_DESTRUCTIVE_ONLY) != 0;
    let interruptible = (flags & POLL_INTERRUPTIBLE) != 0;
    let dpi_flags = (if non_destructive { 1u32 } else { 4u32 })
        | (if interruptible { 2u32 } else { 0u32 });
    let masked = (dpi_flags & !1u32) as i32;
    if non_destructive {
        masked - 1
    } else {
        masked
    }
}

unsafe fn poll_display_children(p: *const u8) -> Result<NTSTATUS> {
    packet(p, POLL_DISPLAY_CHILDREN_SIZE, false)?;
    let mut raw = [0u8; POLL_DISPLAY_CHILDREN_SIZE];
    memory::read_guest_io_bytes(p, &mut raw).map_err(|_| INVALID)?;

    let h_adapter = rd_u32(&raw, 0x00);
    let flags = normalize_poll_flags(rd_u32(&raw, 0x04));
    let poll_level = compute_poll_level(flags);
    let now = Instant::now();

    if (flags & POLL_ALL_ADAPTERS) != 0 {
        // Retail 0x3d2c9e..0x3d2cc4: PollAllAdapters requires hAdapter == 0.
        if h_adapter != 0 {
            return Err(INVALID);
        }
        let luid = dxgi::adapter_luid();
        let live = monitor::guest_monitors(false);
        if luid == 0 || live.is_empty() {
            return Ok(STATUS_SUCCESS);
        }
        let st = state().poll_adapter(luid, poll_level, now, &live)?;
        // Retail DXGGLOBAL::PollDisplayChildrenAll (0x3d310c..0x3d310e):
        // positive informational STATUS_GRAPHICS_POLLING_TOO_FREQUENTLY is
        // not propagated; only negative error statuses override STATUS_SUCCESS.
        return Ok(if st < 0 { st } else { STATUS_SUCCESS });
    }

    let luid = adapter::current_luid(h_adapter)?;
    let live = monitor::guest_monitors(false);
    if live.is_empty() {
        return Ok(STATUS_SUCCESS);
    }
    state().poll_adapter(luid, poll_level, now, &live)
}

/// Polls guest display child connections with retail per-adapter 1-second
/// poll-level throttling (`D3DKMT_POLLDISPLAYCHILDREN`, 0x08 B).
pub unsafe extern "win64" fn NtGdiDdDDIPollDisplayChildren(p: *const u8) -> NTSTATUS {
    match poll_display_children(p) {
        Ok(st) => st,
        Err(st) => st,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::display::{build_displays, with_test_displays, ScreenDesc};
    use crate::teb;
    use crate::user32::TEST_SERIAL;
    use std::ptr::{null, null_mut};

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;
    const DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION: u32 = 8;
    const VIRTUAL_RES_PKT_SIZE: usize = 24;

    fn reset_state() {
        *state() = ChildrenState::default();
    }

    fn read_wide_z(buf: &[u8], off: usize, max_chars: usize) -> String {
        let mut units = Vec::new();
        for i in 0..max_chars {
            let p = off + i * 2;
            let u = u16::from_le_bytes([buf[p], buf[p + 1]]);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        String::from_utf16_lossy(&units)
    }

    unsafe fn open_adapter() -> Option<(u64, u32)> {
        let luid = dxgi::adapter_luid();
        if luid == 0 {
            return None;
        }
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        assert_eq!(
            adapter::open_from_luid(pkt.as_mut_ptr().cast()),
            STATUS_SUCCESS
        );
        Some((luid, pkt[2]))
    }

    unsafe fn close_adapter(h_adapter: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(h_adapter).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn set_virtual_res_disabled(luid: u64, target_id: u32, disabled: bool) {
        let mut pkt = [0u8; VIRTUAL_RES_PKT_SIZE];
        wr_u32(
            &mut pkt,
            0,
            DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION,
        );
        wr_u32(&mut pkt, 4, VIRTUAL_RES_PKT_SIZE as u32);
        wr_u64(&mut pkt, 8, luid);
        wr_u32(&mut pkt, 16, target_id);
        wr_u32(&mut pkt, 20, u32::from(disabled));
        assert_eq!(
            monitor::nt_display_config_set_device_info(pkt.as_ptr()),
            STATUS_SUCCESS
        );
    }

    #[test]
    fn poll_flag_and_level_math_matches_retail() {
        assert_eq!(normalize_poll_flags(0x00), 0x00);
        assert_eq!(normalize_poll_flags(0x1F), 0x1F);
        assert_eq!(normalize_poll_flags(0x20), 0x00);
        assert_eq!(normalize_poll_flags(0x28), 0x00);
        assert_eq!(normalize_poll_flags(0x29), 0x01);

        assert_eq!(compute_poll_level(0x01), -1); // NonDestructiveOnly
        assert_eq!(compute_poll_level(0x11), 1); // NonDestructiveOnly | PollInterruptible
        assert_eq!(compute_poll_level(0x00), 4); // destructive
        assert_eq!(compute_poll_level(0x10), 6); // destructive | PollInterruptible
    }

    #[test]
    fn ddisplay_enum_validates_memory_alignment_and_sizing() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();

        unsafe {
            teb::set_last_error(0x1357_2468);
            assert_eq!(NtGdiDdDDIDDisplayEnum(null_mut()), INVALID);
            assert_eq!(teb::last_error(), 0x1357_2468);

            // Read-only header and guard-straddling header must fail cleanly.
            let ro = memory::VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!ro.is_null());
            let mut old = 0u32;
            assert_ne!(memory::VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &mut old), 0);
            assert_eq!(NtGdiDdDDIDDisplayEnum(ro.cast()), INVALID);

            let pair = memory::VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!pair.is_null());
            assert_ne!(
                memory::VirtualProtect(
                    pair.cast::<u8>().add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old,
                ),
                0
            );
            assert_eq!(
                NtGdiDdDDIDDisplayEnum(pair.cast::<u8>().add(PAGE_STRIDE - 0x10)),
                INVALID
            );

            // Misaligned pAdapters / pTargets when count > 0 must fail with INVALID.
            let mut raw_ad = [0u32; DDISPLAY_ADAPTER_INFO_SIZE / 4 + 2];
            let mut raw_tg = [0u32; DDISPLAY_TARGET_INFO_SIZE / 4 + 2];
            let mut hdr = [0u8; DDISPLAY_ENUM_SIZE];
            wr_u32(&mut hdr, 0x04, 1);
            wr_u64(&mut hdr, 0x08, raw_ad.as_mut_ptr().cast::<u8>().add(1) as u64);
            assert_eq!(NtGdiDdDDIDDisplayEnum(hdr.as_mut_ptr()), INVALID);

            hdr.fill(0);
            wr_u32(&mut hdr, 0x04, 1);
            wr_u64(&mut hdr, 0x08, 0); // NULL with count > 0
            assert_eq!(NtGdiDdDDIDDisplayEnum(hdr.as_mut_ptr()), INVALID);

            hdr.fill(0);
            wr_u32(&mut hdr, 0x14, 1);
            wr_u64(&mut hdr, 0x18, raw_tg.as_mut_ptr().cast::<u8>().add(2) as u64);
            assert_eq!(NtGdiDdDDIDDisplayEnum(hdr.as_mut_ptr()), INVALID);

            // Read-only target array when count > 0 must fail with INVALID.
            hdr.fill(0);
            wr_u32(&mut hdr, 0x14, 1);
            wr_u64(&mut hdr, 0x18, ro as u64);
            assert_eq!(NtGdiDdDDIDDisplayEnum(hdr.as_mut_ptr()), INVALID);

            // Overflowing count * elem_size must fail cleanly.
            hdr.fill(0);
            wr_u32(&mut hdr, 0x04, u32::MAX);
            wr_u64(&mut hdr, 0x08, raw_ad.as_mut_ptr() as u64);
            assert_eq!(NtGdiDdDDIDDisplayEnum(hdr.as_mut_ptr()), INVALID);

            assert_ne!(memory::VirtualFree(ro, 0, MEM_RELEASE), 0);
            assert_ne!(memory::VirtualFree(pair, 0, MEM_RELEASE), 0);
            assert_eq!(teb::last_error(), 0x1357_2468);
        }
    }

    #[test]
    fn ddisplay_enum_matches_live_guest_display_and_virtual_res_transaction() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();

        let luid = dxgi::adapter_luid();
        let mons = monitor::guest_monitors(false);
        if luid == 0 || mons.is_empty() {
            return;
        }
        let expected_targets = mons.len().min(MAX_TRACKED_TARGETS) as u32;

        unsafe {
            // 1. Two-phase size query (0, NULL, 0, NULL).
            let mut hdr = [0u8; DDISPLAY_ENUM_SIZE];
            assert_eq!(NtGdiDdDDIDDisplayEnum(hdr.as_mut_ptr()), BUFFER_TOO_SMALL);
            assert_eq!(rd_u32(&hdr, 0x00), 1);
            assert_eq!(rd_u32(&hdr, 0x10), expected_targets);

            // 2. Partial capacity (adapters fit, targets short): BUFFER_TOO_SMALL,
            //    canary in adapter buffer must remain untouched.
            let mut ad_words = vec![0xA5A5_A5A5u32; DDISPLAY_ADAPTER_INFO_SIZE / 4];
            hdr.fill(0);
            wr_u32(&mut hdr, 0x04, 1);
            wr_u64(&mut hdr, 0x08, ad_words.as_mut_ptr() as u64);
            assert_eq!(NtGdiDdDDIDDisplayEnum(hdr.as_mut_ptr()), BUFFER_TOO_SMALL);
            assert_eq!(rd_u32(&hdr, 0x00), 1);
            assert_eq!(rd_u32(&hdr, 0x10), expected_targets);
            assert!(ad_words.iter().all(|&w| w == 0xA5A5_A5A5));

            // 3. Full enumeration with unaligned header (+1).
            let mut tg_words =
                vec![0u32; expected_targets as usize * (DDISPLAY_TARGET_INFO_SIZE / 4)];
            let mut unaligned = [0u8; DDISPLAY_ENUM_SIZE + 4];
            wr_u32(&mut unaligned, 1 + 0x04, 1);
            wr_u64(&mut unaligned, 1 + 0x08, ad_words.as_mut_ptr() as u64);
            wr_u32(&mut unaligned, 1 + 0x14, expected_targets);
            wr_u64(&mut unaligned, 1 + 0x18, tg_words.as_mut_ptr() as u64);
            assert_eq!(
                NtGdiDdDDIDDisplayEnum(unaligned.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            assert_eq!(rd_u32(&unaligned, 1 + 0x00), 1);
            assert_eq!(rd_u32(&unaligned, 1 + 0x10), expected_targets);

            let ad_buf = std::slice::from_raw_parts(
                ad_words.as_ptr().cast::<u8>(),
                DDISPLAY_ADAPTER_INFO_SIZE,
            );
            let tg_buf = std::slice::from_raw_parts(
                tg_words.as_ptr().cast::<u8>(),
                expected_targets as usize * DDISPLAY_TARGET_INFO_SIZE,
            );

            let info = setupapi::primary_display_adapter();
            assert_eq!(rd_u64(&ad_buf, 0x000), luid);
            assert_eq!(rd_u64(&ad_buf, 0x008), 0);
            assert_eq!(
                read_wide_z(&ad_buf, 0x010, MAX_PATH_CHARS),
                info.interface_path
            );
            assert_eq!(rd_u32(&ad_buf, 0x218), KMT_DRIVERVERSION_WDDM_3_2);
            assert_eq!(rd_u32(&ad_buf, 0x21c), expected_targets);
            assert_eq!(rd_u32(&ad_buf, 0x220), info.vendor_id);
            assert_eq!(rd_u32(&ad_buf, 0x224), info.device_id);
            assert_eq!(rd_u32(&ad_buf, 0x228), (info.subsys_id >> 16) & 0xFFFF);
            assert_eq!(rd_u32(&ad_buf, 0x22c), info.subsys_id & 0xFFFF);
            assert_eq!(rd_u32(&ad_buf, 0x230), dxgi::REVISION_APPLE);
            assert_eq!(rd_u32(&ad_buf, 0x234), DDISPLAY_ADAPTER_FLAGS_DEFAULT);

            let t0 = &tg_buf[..DDISPLAY_TARGET_INFO_SIZE];
            assert_eq!(rd_u64(t0, 0x000), luid);
            assert_eq!(rd_u32(t0, 0x008), 0);
            assert_eq!(read_wide_z(t0, 0x00c, MAX_PATH_CHARS), "APP0001_UID1");
            assert_eq!(
                read_wide_z(t0, 0x214, MAX_PATH_CHARS),
                monitor::monitor_interface_name(0)
            );
            assert_eq!(rd_u32(t0, 0x41c), TARGET_USAGE_STANDARD);
            assert_eq!(rd_u32(t0, 0x420), MONITOR_TYPE_REGULAR);
            assert_eq!(rd_u32(t0, 0x424), TARGET_ID_NONE);
            assert_eq!(rd_u32(t0, 0x428), TARGET_ID_NONE);
            assert_ne!(rd_u32(t0, 0x42c), 0);
            assert_eq!(rd_u32(t0, 0x430), HPD_AWARENESS_ALWAYS_CONNECTED);
            assert_eq!(rd_u32(t0, 0x434), MONITOR_ORIENTATION_DEFAULT);
            assert_eq!(rd_u32(t0, 0x438), MONITOR_ORIENTATION_DEFAULT);

            // 4. Live CCD transaction: toggling SET_SUPPORT_VIRTUAL_RESOLUTION
            //    must flip target Flags bits 1..2 in NtGdiDdDDIDDisplayEnum.
            let was_disabled = monitor::virtual_resolution_disabled(0);
            set_virtual_res_disabled(luid, 0, true);
            assert_eq!(
                NtGdiDdDDIDDisplayEnum(unaligned.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            let tg_after_disable = std::slice::from_raw_parts(
                tg_words.as_ptr().cast::<u8>(),
                DDISPLAY_TARGET_INFO_SIZE,
            );
            assert_eq!(
                rd_u32(tg_after_disable, 0x43c),
                DDISPLAY_TARGET_FLAG_CONNECTED
            );

            set_virtual_res_disabled(luid, 0, false);
            assert_eq!(
                NtGdiDdDDIDDisplayEnum(unaligned.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            let tg_after_enable = std::slice::from_raw_parts(
                tg_words.as_ptr().cast::<u8>(),
                DDISPLAY_TARGET_INFO_SIZE,
            );
            assert_eq!(
                rd_u32(tg_after_enable, 0x43c),
                DDISPLAY_TARGET_FLAG_CONNECTED | DDISPLAY_TARGET_FLAG_VIRTUAL_MODE_MASK
            );
            if was_disabled {
                set_virtual_res_disabled(luid, 0, true);
            }
            reset_state();
        }
    }

    #[test]
    fn poll_display_children_validates_throttles_escalates_and_reconciles() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_state();

        unsafe {
            teb::set_last_error(0x2468_1357);
            assert_eq!(NtGdiDdDDIPollDisplayChildren(null()), INVALID);
            assert_eq!(teb::last_error(), 0x2468_1357);

            // Invalid handle for single-adapter poll.
            let mut pkt = [0u8; POLL_DISPLAY_CHILDREN_SIZE];
            assert_eq!(NtGdiDdDDIPollDisplayChildren(pkt.as_ptr()), INVALID);
            wr_u32(&mut pkt, 0, 0xDEAD_BEEF);
            assert_eq!(NtGdiDdDDIPollDisplayChildren(pkt.as_ptr()), INVALID);

            // PollAllAdapters requires hAdapter == 0.
            wr_u32(&mut pkt, 0, 1);
            wr_u32(&mut pkt, 4, POLL_ALL_ADAPTERS);
            assert_eq!(NtGdiDdDDIPollDisplayChildren(pkt.as_ptr()), INVALID);

            // Reserved bits >= 0x20 collapse flags to bit 0 (clearing PollAllAdapters).
            wr_u32(&mut pkt, 0, 0);
            wr_u32(&mut pkt, 4, 0x20 | POLL_ALL_ADAPTERS);
            assert_eq!(NtGdiDdDDIPollDisplayChildren(pkt.as_ptr()), INVALID);

            let Some((_luid, h_adapter)) = open_adapter() else {
                return;
            };

            // Escalation ladder inside 1s window:
            //   0x01 (-1) -> SUCCESS, repeat -> POLLING_TOO_FREQUENTLY
            //   0x11 ( 1) -> SUCCESS, repeat -> POLLING_TOO_FREQUENTLY
            //   0x00 ( 4) -> SUCCESS, repeat -> POLLING_TOO_FREQUENTLY
            //   0x10 ( 6) -> SUCCESS, repeat -> POLLING_TOO_FREQUENTLY
            for &flags in &[0x01u32, 0x11u32, 0x00u32, 0x10u32] {
                let mut unaligned = [0u8; POLL_DISPLAY_CHILDREN_SIZE + 4];
                wr_u32(&mut unaligned, 1, h_adapter);
                wr_u32(&mut unaligned, 5, flags);
                assert_eq!(
                    NtGdiDdDDIPollDisplayChildren(unaligned.as_ptr().add(1)),
                    STATUS_SUCCESS
                );
                assert_eq!(
                    NtGdiDdDDIPollDisplayChildren(unaligned.as_ptr().add(1)),
                    POLLING_TOO_FREQUENTLY
                );
            }

            // PollAllAdapters with hAdapter == 0 succeeds even while throttled
            // (matches PollDisplayChildrenAll cmovsl at dxgkrnl 0x3d310e).
            wr_u32(&mut pkt, 0, 0);
            wr_u32(&mut pkt, 4, POLL_ALL_ADAPTERS | 0x02 | 0x04);
            assert_eq!(NtGdiDdDDIPollDisplayChildren(pkt.as_ptr()), STATUS_SUCCESS);

            // Topology change reconciliation updates DDisplayEnum target count
            // and ConnectionId.
            let one = build_displays(
                &[ScreenDesc {
                    id: 101,
                    frame_pt: (0.0, 0.0, 1280.0, 720.0),
                    visible_pt: (0.0, 0.0, 1280.0, 720.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "Display A".into(),
                }],
                28.0,
                false,
            );
            let two = build_displays(
                &[
                    ScreenDesc {
                        id: 101,
                        frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                        visible_pt: (0.0, 0.0, 1920.0, 1080.0),
                        backing_scale: 1.0,
                        refresh_hz: 60,
                        name: "Display A".into(),
                    },
                    ScreenDesc {
                        id: 202,
                        frame_pt: (1920.0, 0.0, 1280.0, 720.0),
                        visible_pt: (1920.0, 0.0, 1280.0, 720.0),
                        backing_scale: 1.0,
                        refresh_hz: 60,
                        name: "Display B".into(),
                    },
                ],
                28.0,
                false,
            );

            reset_state();
            let mut ad_words = vec![0u32; DDISPLAY_ADAPTER_INFO_SIZE / 4];
            let mut tg_words = vec![0u32; 2 * (DDISPLAY_TARGET_INFO_SIZE / 4)];
            let mut enum_hdr = [0u8; DDISPLAY_ENUM_SIZE];
            wr_u32(&mut enum_hdr, 0x04, 1);
            wr_u64(&mut enum_hdr, 0x08, ad_words.as_mut_ptr() as u64);
            wr_u32(&mut enum_hdr, 0x14, 2);
            wr_u64(&mut enum_hdr, 0x18, tg_words.as_mut_ptr() as u64);

            let conn_before = with_test_displays(one, || {
                assert_eq!(
                    NtGdiDdDDIDDisplayEnum(enum_hdr.as_mut_ptr()),
                    STATUS_SUCCESS
                );
                assert_eq!(rd_u32(&enum_hdr, 0x10), 1);
                let tg_slice = std::slice::from_raw_parts(
                    tg_words.as_ptr().cast::<u8>(),
                    2 * DDISPLAY_TARGET_INFO_SIZE,
                );
                rd_u32(tg_slice, 0x42c)
            });

            with_test_displays(two, || {
                wr_u32(&mut pkt, 0, h_adapter);
                wr_u32(&mut pkt, 4, POLL_NON_DESTRUCTIVE_ONLY);
                assert_eq!(NtGdiDdDDIPollDisplayChildren(pkt.as_ptr()), STATUS_SUCCESS);

                assert_eq!(
                    NtGdiDdDDIDDisplayEnum(enum_hdr.as_mut_ptr()),
                    STATUS_SUCCESS
                );
                assert_eq!(rd_u32(&enum_hdr, 0x10), 2);
                let tg_slice = std::slice::from_raw_parts(
                    tg_words.as_ptr().cast::<u8>(),
                    2 * DDISPLAY_TARGET_INFO_SIZE,
                );
                let conn_after_0 = rd_u32(tg_slice, 0x42c);
                let conn_after_1 = rd_u32(tg_slice, DDISPLAY_TARGET_INFO_SIZE + 0x42c);
                assert_ne!(conn_after_0, conn_before);
                assert_ne!(conn_after_1, 0);
                assert_ne!(conn_after_0, conn_after_1);
            });

            close_adapter(h_adapter);
            // Stale closed handle must be rejected.
            wr_u32(&mut pkt, 0, h_adapter);
            wr_u32(&mut pkt, 4, 0);
            assert_eq!(NtGdiDdDDIPollDisplayChildren(pkt.as_ptr()), INVALID);
            assert_eq!(teb::last_error(), 0x2468_1357);
            reset_state();
        }
    }
}
