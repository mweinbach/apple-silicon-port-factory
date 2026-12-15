//! Live local compositor statistics, analog-exclusive mode, and buffer usage
//! syscalls for bound guest `CompositionSurfaceHandle` objects (`win32u::bind309`).
//!
//! # Implemented exports (4 `win32u.dll` syscalls)
//! - `NtSetCompositionSurfaceAnalogExclusive(surface: HANDLE, analog_exclusive: BOOL) -> NTSTATUS`
//! - `NtSetCompositionSurfaceStatistics(surface: HANDLE, binding_id: *const u64, stats: *const u8) -> NTSTATUS`
//! - `NtQueryCompositionSurfaceStatistics(surface: HANDLE, out_stats: *mut u8) -> NTSTATUS`
//! - `NtSetCompositionSurfaceBufferUsage(surface: HANDLE, binding_id: *const u64, usage: u32, usage_flag: BOOL, usage_value: u32) -> NTSTATUS`
//!
//! # Primary factual ABI & lifecycle evidence (static read-only PE inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `dxgkrnl.sys`
//! (`ImageBase 0x1c0000000`) and `dxgkrnl.pdb`:
//! - `CCompositionBuffer::CCompositionBuffer` (`0x1d65c`): zeroes `buf+0x28..+0x2c`
//!   (`active`, `bIsAnalog`, `has_statistics`) and the 64-byte `CSM_BUFFER_STATISTICS`
//!   at `buf+0xc0..+0x100`.
//! - `CompositionSurfaceObject::ObjectInit` (`0x4a9c0`): zeroes `surf+0x79`
//!   (`obj+0xa1`, `analog_exclusive`); neither `Bind` (`0x1d2d0`/`0x1db90`) nor
//!   `UnBind` (`0x1d1e8`) clears it.
//! - `NtSetCompositionSurfaceAnalogExclusive` (`0x97be0..0x97cdc`):
//!   - 2 args `(hSurface, BOOL analog_exclusive)`.
//!   - Gates on DWM (`DXGGLOBAL` win32k callout `+0x238`, mapped to
//!     `dconn::connected_peer()`) -> `STATUS_ACCESS_DENIED` (`0xC0000022`) before
//!     handle resolution.
//!   - Resolves `hSurface` with `COMPOSITIONOBJECT_WRITE` (`0x2`) and stores
//!     `surf+0x79 = (analog_exclusive != 0)`. When `analog_exclusive == 0`,
//!     retail calls `CTokenManager::ClearAnalogTokenQueue` (`vtable+0x80`,
//!     no-op here because no analog tokens are produced).
//! - `NtSetCompositionSurfaceStatistics` (`0x97cf0..0x97ec8`, SEH `0x97d2b..0x97d84`):
//!   - 3 args `(hSurface, const uint64_t* binding_id, const uint8_t* stats [0x20 bytes])`.
//!   - Checks `stats == NULL || binding_id == NULL -> STATUS_INVALID_PARAMETER`
//!     and captures 8-byte `binding_id` + 32-byte `stats` (`STATUS_ACCESS_VIOLATION`
//!     on fault) before the DWM gate (`STATUS_ACCESS_DENIED`).
//!   - Resolves `hSurface` with `COMPOSITIONOBJECT_WRITE` (`0x2`).
//!   - Requires `surf+0x79 != 0` (`analog_exclusive`); otherwise returns
//!     `STATUS_UNSUCCESSFUL` (`0xC0000001`) before buffer lookup.
//!   - Looks up exact `binding_id` across active and inactive buffers via
//!     `CCompositionSurface::FindBuffer` (`0x38310`, no `0 -> last_binding_id`
//!     fallback). If found: copies 32 bytes to `buf+0xd8..+0xf8`
//!     (`CSM_BUFFER_STATISTICS+0x18..+0x38`), zeroes `buf+0xd0` (`+0x10`) and
//!     `buf+0xf8` (`+0x38`), and sets `buf+0x2a = 1` (`has_statistics = true`),
//!     preserving buffer usage at `buf+0xc4..+0xd0`. If not found: no-op
//!     returning `STATUS_SUCCESS` (`0x97e52..0x97e54`).
//! - `NtQueryCompositionSurfaceStatistics` (`0x3b420..0x3b701`, SEH `0x3b617..0x3b66e`):
//!   - 2 args `(hSurface, CSM_BUFFER_STATISTICS* out_stats [0x40 bytes])`. No DWM gate.
//!   - Resolves `hSurface` with `COMPOSITIONOBJECT_READ` (`0x1`).
//!   - Reads the active buffer (`CCompositionSurface::GetActiveBuffer`, head
//!     buffer with `active != 0`) and requires `buf+0x2a != 0` (`has_statistics`);
//!     otherwise returns `STATUS_UNSUCCESSFUL` (`0xC0000001`) with a zeroed
//!     64-byte payload.
//!   - Always executes output writeout: `out_stats == NULL` overrides status to
//!     `STATUS_INVALID_PARAMETER`; unwritable `out_stats` overrides to
//!     `STATUS_ACCESS_VIOLATION`; writable `out_stats` receives 64 zero bytes on
//!     error or `buf+0xc0..+0x100` on success.
//! - `NtSetCompositionSurfaceBufferUsage` (`0x1dc80..0x1de14`, SEH `0x1dcb8..0x1dce0`):
//!   - 5 args `(hSurface, const uint64_t* binding_id, u32 usage, BOOL usage_flag, u32 usage_value)`.
//!   - Checks `binding_id == NULL -> STATUS_INVALID_PARAMETER`, captures 8-byte
//!     `binding_id` (`STATUS_ACCESS_VIOLATION` on fault), and checks `usage <= 2`
//!     (`> 2 -> STATUS_INVALID_PARAMETER`) before the DWM gate (`dconn::connected_peer()`
//!     `-> STATUS_ACCESS_DENIED`).
//!   - Resolves `hSurface` with `COMPOSITIONOBJECT_WRITE` (`0x2`).
//!   - Looks up exact `binding_id` across active and inactive buffers (inlined
//!     `FindBuffer`, `0x1dd76..0x1dda0`). Does not require `analog_exclusive` and
//!     does not set `has_statistics`. If found: stores `usage` (`+0x04`),
//!     `u32::from(usage_flag != 0)` (`+0x08`), and `usage_value` (`+0x0c`). If
//!     not found: no-op returning `STATUS_SUCCESS` (`0x1dda2..0x1dda5`).

use super::{lock_bindings, resolve_surface, BoundBuffer, SurfaceBindings, CSM_BUFFER_STATS_SIZE};
use crate::kernel32::guest::{self, OutputBatch};
use crate::misc::dcomp;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::types::{BOOL, HANDLE, NTSTATUS};

const CSM_FRAME_STATS_SIZE: usize = 0x20;
const CSM_MAX_BUFFER_USAGE: u32 = 2;

const CSM_STATS_USAGE_OFFSET: usize = 0x04;
const CSM_STATS_USAGE_FLAG_OFFSET: usize = 0x08;
const CSM_STATS_USAGE_VALUE_OFFSET: usize = 0x0c;
const CSM_STATS_ZERO_D0_OFFSET: usize = 0x10;
const CSM_STATS_FRAME_OFFSET: usize = 0x18;
const CSM_STATS_ZERO_F8_OFFSET: usize = 0x38;

impl BoundBuffer {
    fn set_frame_statistics(&mut self, frame_stats: &[u8; CSM_FRAME_STATS_SIZE]) {
        self.statistics[CSM_STATS_ZERO_D0_OFFSET..CSM_STATS_ZERO_D0_OFFSET + 4].fill(0);
        self.statistics[CSM_STATS_FRAME_OFFSET..CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE]
            .copy_from_slice(frame_stats);
        self.statistics[CSM_STATS_ZERO_F8_OFFSET..CSM_STATS_ZERO_F8_OFFSET + 4].fill(0);
        self.has_statistics = true;
    }

    fn set_usage(&mut self, usage: u32, usage_flag: bool, usage_value: u32) {
        self.statistics[CSM_STATS_USAGE_OFFSET..CSM_STATS_USAGE_OFFSET + 4]
            .copy_from_slice(&usage.to_le_bytes());
        self.statistics[CSM_STATS_USAGE_FLAG_OFFSET..CSM_STATS_USAGE_FLAG_OFFSET + 4]
            .copy_from_slice(&u32::from(usage_flag).to_le_bytes());
        self.statistics[CSM_STATS_USAGE_VALUE_OFFSET..CSM_STATS_USAGE_VALUE_OFFSET + 4]
            .copy_from_slice(&usage_value.to_le_bytes());
    }
}

/// Sets or clears the analog-exclusive state on a guest `CompositionSurfaceHandle`
/// for the live local compositor (`COMPOSITIONOBJECT_WRITE` required).
pub unsafe extern "win64" fn NtSetCompositionSurfaceAnalogExclusive(
    surface: HANDLE,
    analog_exclusive: BOOL,
) -> NTSTATUS {
    let Some(_peer) = super::super::dconn::connected_peer() else {
        return STATUS_ACCESS_DENIED;
    };
    let (surface_id, _surface_obj) = match resolve_surface(surface, dcomp::COMPOSITIONOBJECT_WRITE)
    {
        Ok(resolved) => resolved,
        Err(status) => return status,
    };

    let mut map = lock_bindings();
    if analog_exclusive != 0 {
        if !map.contains_key(&surface_id) && map.try_reserve(1).is_err() {
            return STATUS_NO_MEMORY;
        }
        map.entry(surface_id).or_default().analog_exclusive = true;
    } else if let Some(entry) = map.get_mut(&surface_id) {
        entry.analog_exclusive = false;
    }
    STATUS_SUCCESS
}

/// Stores 32-byte frame statistics on an exact active or inactive binding
/// generation of an analog-exclusive `CompositionSurfaceHandle` for the live
/// local compositor (`COMPOSITIONOBJECT_WRITE` required).
pub unsafe extern "win64" fn NtSetCompositionSurfaceStatistics(
    surface: HANDLE,
    binding_id: *const u64,
    stats: *const u8,
) -> NTSTATUS {
    if stats.is_null() || binding_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(id_bytes) = guest::read::<8>(binding_id.cast()) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let Ok(frame_stats) = guest::read::<CSM_FRAME_STATS_SIZE>(stats) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let captured_id = u64::from_le_bytes(id_bytes);

    let Some(_peer) = super::super::dconn::connected_peer() else {
        return STATUS_ACCESS_DENIED;
    };
    let (surface_id, _surface_obj) = match resolve_surface(surface, dcomp::COMPOSITIONOBJECT_WRITE)
    {
        Ok(resolved) => resolved,
        Err(status) => return status,
    };

    let mut map = lock_bindings();
    let Some(entry) = map.get_mut(&surface_id) else {
        return STATUS_UNSUCCESSFUL;
    };
    if !entry.analog_exclusive {
        return STATUS_UNSUCCESSFUL;
    }
    if let Some(buf) = entry.find_exact_mut(captured_id) {
        buf.set_frame_statistics(&frame_stats);
    }
    STATUS_SUCCESS
}

/// Queries the 64-byte `CSM_BUFFER_STATISTICS` of the currently active bound
/// buffer on a guest `CompositionSurfaceHandle` (`COMPOSITIONOBJECT_READ`
/// required; no compositor connection gate).
pub unsafe extern "win64" fn NtQueryCompositionSurfaceStatistics(
    surface: HANDLE,
    out_stats: *mut u8,
) -> NTSTATUS {
    if out_stats.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(output) = OutputBatch::capture([(out_stats as usize, CSM_BUFFER_STATS_SIZE)]) else {
        return STATUS_ACCESS_VIOLATION;
    };

    let mut out = [0u8; CSM_BUFFER_STATS_SIZE];
    let status = match resolve_surface(surface, dcomp::COMPOSITIONOBJECT_READ) {
        Err(status) => status,
        Ok((surface_id, _surface_obj)) => {
            let map = lock_bindings();
            match map
                .get(&surface_id)
                .and_then(SurfaceBindings::active_buffer)
                .filter(|buf| buf.has_statistics)
            {
                Some(buf) => {
                    out = buf.statistics;
                    STATUS_SUCCESS
                }
                None => STATUS_UNSUCCESSFUL,
            }
        }
    };

    if !output.publish([&out]) {
        return STATUS_ACCESS_VIOLATION;
    }
    status
}

/// Records buffer usage fields (`usage` in `0..=2`, normalized `usage_flag`,
/// `usage_value`) on an exact active or inactive binding generation of a guest
/// `CompositionSurfaceHandle` for the live local compositor
/// (`COMPOSITIONOBJECT_WRITE` required).
pub unsafe extern "win64" fn NtSetCompositionSurfaceBufferUsage(
    surface: HANDLE,
    binding_id: *const u64,
    usage: u32,
    usage_flag: BOOL,
    usage_value: u32,
) -> NTSTATUS {
    if binding_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(id_bytes) = guest::read::<8>(binding_id.cast()) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if usage > CSM_MAX_BUFFER_USAGE {
        return STATUS_INVALID_PARAMETER;
    }
    let captured_id = u64::from_le_bytes(id_bytes);

    let Some(_peer) = super::super::dconn::connected_peer() else {
        return STATUS_ACCESS_DENIED;
    };
    let (surface_id, _surface_obj) = match resolve_surface(surface, dcomp::COMPOSITIONOBJECT_WRITE)
    {
        Ok(resolved) => resolved,
        Err(status) => return status,
    };

    let mut map = lock_bindings();
    if let Some(buf) = map
        .get_mut(&surface_id)
        .and_then(|entry| entry.find_exact_mut(captured_id))
    {
        buf.set_usage(usage, usage_flag != 0, usage_value);
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::process::{GetCurrentProcess, GetCurrentProcessId};
    use crate::kernel32::threads::{CloseHandle, CreateEventW, DuplicateHandle};
    use crate::misc::win32u::bind309::tests::{
        build_buffer_info, close_kmt_device, make_shared_resource, open_kmt_device, AlignedPage,
    };
    use crate::misc::win32u::bind309::{
        read_u32_le, NtBindCompositionSurface, NtUnBindCompositionSurface,
    };
    use crate::misc::win32u::{composition, dconn, kmt};
    use crate::ntdll::{STATUS_INVALID_HANDLE, STATUS_OBJECT_TYPE_MISMATCH};
    use crate::teb;
    use crate::types::{FALSE, S_OK, TRUE};
    use std::ptr::{null, null_mut};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;

    struct ConnGuard(HANDLE);

    impl ConnGuard {
        unsafe fn connect() -> Self {
            let mut h: HANDLE = null_mut();
            assert_eq!(dconn::NtDCompositionCreateConnection(1, null_mut(), &mut h), STATUS_SUCCESS);
            assert!(!h.is_null());
            assert!(dconn::connected_peer().is_some());
            Self(h)
        }

        unsafe fn disconnect(mut self) {
            let h = std::mem::replace(&mut self.0, null_mut());
            assert_eq!(dconn::NtDCompositionDestroyConnection(h), STATUS_SUCCESS);
            assert!(dconn::connected_peer().is_none());
        }
    }

    impl Drop for ConnGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = dconn::NtDCompositionDestroyConnection(self.0);
                }
            }
        }
    }

    fn sample_frame_stats(seed: u8) -> [u8; CSM_FRAME_STATS_SIZE] {
        std::array::from_fn(|i| seed.wrapping_add((i as u8).wrapping_mul(7)))
    }

    #[test]
    fn compositor_gate_and_input_validation_precedence() {
        unsafe {
            assert!(dconn::connected_peer().is_none());
            let mut h_surf: HANDLE = null_mut();
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    &mut h_surf,
                ),
                STATUS_SUCCESS
            );
            let (surf_id, _) = dcomp::composition_surface_info(h_surf).unwrap();

            let guard_pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!guard_pair.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    guard_pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let noaccess = guard_pair.add(PAGE_STRIDE);

            let id = 1u64;
            let frame = sample_frame_stats(0x11);
            let mut out = [0xAAu8; CSM_BUFFER_STATS_SIZE];

            teb::set_last_error(0x3091_2222);

            // Disconnected: AnalogExclusive gates before handle validation.
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(null_mut(), 1), STATUS_ACCESS_DENIED);
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_surf, 1), STATUS_ACCESS_DENIED);
            assert!(!lock_bindings().contains_key(&surf_id));

            // Disconnected: SetStatistics checks NULL and captures 8+32 bytes before gate.
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, noaccess.cast(), null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, null(), noaccess),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, guard_pair.add(PAGE_STRIDE - 4).cast(), frame.as_ptr()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, &id, guard_pair.add(PAGE_STRIDE - 16)),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(null_mut(), &id, frame.as_ptr()),
                STATUS_ACCESS_DENIED
            );

            // Disconnected: BufferUsage checks NULL, captures 8-byte id, and checks usage <= 2 before gate.
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_surf, null(), 99, 1, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_surf, guard_pair.add(PAGE_STRIDE - 4).cast(), 99, 1, 0),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(null_mut(), &id, 3, 0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(null_mut(), &id, u32::MAX, 0, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(null_mut(), &id, 2, 1, 7),
                STATUS_ACCESS_DENIED
            );

            // QueryStatistics has no compositor gate; unbound surface returns STATUS_UNSUCCESSFUL and zeros output.
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_UNSUCCESSFUL);
            assert!(out.iter().all(|&b| b == 0));

            // Connect local compositor: AnalogExclusive succeeds on unbound surface, and retiring it cleans up.
            let conn = ConnGuard::connect();
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_surf, 1), STATUS_SUCCESS);
            assert!(lock_bindings().get(&surf_id).is_some_and(|e| e.analog_exclusive));
            conn.disconnect();

            // Disconnecting re-engages the gate without erasing surface state.
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_surf, 0), STATUS_ACCESS_DENIED);
            assert!(lock_bindings().get(&surf_id).is_some_and(|e| e.analog_exclusive));
            assert_eq!(teb::last_error(), 0x3091_2222);

            assert_eq!(CloseHandle(h_surf), TRUE);
            assert!(!lock_bindings().contains_key(&surf_id));
            assert_eq!(VirtualFree(guard_pair.cast(), 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn analog_exclusive_stats_usage_exact_generation_and_inactive_lifecycle() {
        unsafe {
            assert!(dconn::connected_peer().is_none());
            let Some((ad, dev)) = open_kmt_device() else {
                return;
            };
            let conn = ConnGuard::connect();

            let mut page1 = AlignedPage([0u8; 4096]);
            let mut page2 = AlignedPage([0u8; 4096]);
            let (res1, h_res1) = make_shared_resource(dev, page1.0.as_mut_ptr());
            let (res2, h_res2) = make_shared_resource(dev, page2.0.as_mut_ptr());

            let mut h_surf: HANDLE = null_mut();
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    &mut h_surf,
                ),
                STATUS_SUCCESS
            );
            let (surf_id, _) = dcomp::composition_surface_info(h_surf).unwrap();

            let pid = GetCurrentProcessId() as i32;
            let cur = GetCurrentProcess();
            let mut h_alias_dcomp: HANDLE = null_mut();
            let mut h_alias_win32: HANDLE = null_mut();
            assert_eq!(
                composition::NtDCompositionDuplicateHandleToProcess(h_surf, pid, &mut h_alias_dcomp),
                STATUS_SUCCESS
            );
            assert_eq!(
                DuplicateHandle(
                    cur,
                    h_surf,
                    cur,
                    &mut h_alias_win32,
                    0,
                    FALSE,
                    DUPLICATE_SAME_ACCESS,
                ),
                TRUE
            );

            let frame1 = sample_frame_stats(0x21);
            let frame1_inactive = sample_frame_stats(0x41);
            let frame2 = sample_frame_stats(0x61);
            let zero_id = 0u64;
            let missing_id = 999u64;
            let mut out = [0xEEu8; CSM_BUFFER_STATS_SIZE];

            // Unbound: SetStatistics fails with STATUS_UNSUCCESSFUL until analog_exclusive is enabled.
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, &zero_id, frame1.as_ptr()),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_surf, 0x200), STATUS_SUCCESS);
            // Once analog_exclusive is set, missing/unbound binding_id is a no-op returning STATUS_SUCCESS.
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, &missing_id, frame1.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_surf, &missing_id, 1, 1, 0x1234),
                STATUS_SUCCESS
            );

            // Bind #1: analog_exclusive persists across Bind.
            let in1 = build_buffer_info(h_res1, 1, 0, 0, 0, 2, 0x10);
            let mut id1 = 0u64;
            assert_eq!(
                NtBindCompositionSurface(h_surf, 0, 0, 0, in1.as_ptr(), &mut id1),
                STATUS_SUCCESS
            );
            assert_eq!(id1, 1);

            // Setting buffer usage alone does NOT publish statistics (has_statistics remains false).
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_surf, &id1, 2, -5, 0x1122_3344),
                STATUS_SUCCESS
            );
            out.fill(0xCC);
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_UNSUCCESSFUL);
            assert!(out.iter().all(|&b| b == 0));

            // Clearing analog_exclusive blocks SetStatistics even on an existing active binding.
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_alias_dcomp, 0), STATUS_SUCCESS);
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, &id1, frame1.as_ptr()),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_alias_win32, 1), STATUS_SUCCESS);

            // Exact binding generation only: 0 and 999 do not fall back to last_binding_id.
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, &zero_id, frame1.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, &missing_id, frame1.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_UNSUCCESSFUL);

            // Populate statistics on exact id1; preserves previously set usage fields and zeros d0/f8.
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_alias_dcomp, &id1, frame1.as_ptr()),
                STATUS_SUCCESS
            );
            for h in [h_surf, h_alias_dcomp, h_alias_win32] {
                out.fill(0xBB);
                assert_eq!(NtQueryCompositionSurfaceStatistics(h, out.as_mut_ptr()), STATUS_SUCCESS);
                assert_eq!(read_u32_le(&out, 0x00), 0);
                assert_eq!(read_u32_le(&out, CSM_STATS_USAGE_OFFSET), 2);
                assert_eq!(read_u32_le(&out, CSM_STATS_USAGE_FLAG_OFFSET), 1);
                assert_eq!(read_u32_le(&out, CSM_STATS_USAGE_VALUE_OFFSET), 0x1122_3344);
                assert_eq!(read_u32_le(&out, CSM_STATS_ZERO_D0_OFFSET), 0);
                assert_eq!(read_u32_le(&out, 0x14), 0);
                assert_eq!(&out[CSM_STATS_FRAME_OFFSET..CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE], &frame1);
                assert_eq!(read_u32_le(&out, CSM_STATS_ZERO_F8_OFFSET), 0);
                assert_eq!(read_u32_le(&out, 0x3c), 0);
            }

            // Subsequent BufferUsage updates usage fields without clobbering frame statistics.
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_surf, &id1, 1, 0, 0x5566_7788),
                STATUS_SUCCESS
            );
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read_u32_le(&out, CSM_STATS_USAGE_OFFSET), 1);
            assert_eq!(read_u32_le(&out, CSM_STATS_USAGE_FLAG_OFFSET), 0);
            assert_eq!(read_u32_le(&out, CSM_STATS_USAGE_VALUE_OFFSET), 0x5566_7788);
            assert_eq!(&out[CSM_STATS_FRAME_OFFSET..CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE], &frame1);

            // Clearing analog_exclusive still allows querying already-stored active stats.
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_surf, 0), STATUS_SUCCESS);
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(&out[CSM_STATS_FRAME_OFFSET..CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE], &frame1);
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_surf, 1), STATUS_SUCCESS);

            // UnBind(keep_history=1): id1 becomes inactive; QueryStatistics fails (active only),
            // while SetStatistics and BufferUsage still mutate exact inactive id1.
            assert_eq!(NtUnBindCompositionSurface(h_surf, 1), STATUS_SUCCESS);
            out.fill(0xDD);
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_UNSUCCESSFUL);
            assert!(out.iter().all(|&b| b == 0));

            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_surf, &id1, 0, 7, 0xAABB_CCDD),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, &id1, frame1_inactive.as_ptr()),
                STATUS_SUCCESS
            );
            {
                let map = lock_bindings();
                let buf1 = map
                    .get(&surf_id)
                    .unwrap()
                    .buffers
                    .iter()
                    .find(|b| b.binding_id == id1)
                    .unwrap();
                assert!(!buf1.active);
                assert!(buf1.has_statistics);
                assert_eq!(read_u32_le(&buf1.statistics, CSM_STATS_USAGE_OFFSET), 0);
                assert_eq!(read_u32_le(&buf1.statistics, CSM_STATS_USAGE_FLAG_OFFSET), 1);
                assert_eq!(read_u32_le(&buf1.statistics, CSM_STATS_USAGE_VALUE_OFFSET), 0xAABB_CCDD);
                assert_eq!(
                    &buf1.statistics[CSM_STATS_FRAME_OFFSET..CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE],
                    &frame1_inactive
                );
            }

            // Re-bind #2 with keep_history=1: active id2 starts empty and isolated from inactive id1.
            let in2 = build_buffer_info(h_res2, 3, 0, 0, 0, 3, 0x20);
            let mut id2 = 0u64;
            assert_eq!(
                NtBindCompositionSurface(h_surf, 1, 0, 0, in2.as_ptr(), &mut id2),
                STATUS_SUCCESS
            );
            assert_eq!(id2, 2);
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_UNSUCCESSFUL);

            // Mutating inactive id1 while id2 is active leaves id2 untouched.
            let frame1_again = sample_frame_stats(0x81);
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, &id1, frame1_again.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_UNSUCCESSFUL);

            // Populating exact id2 makes QueryStatistics return id2 without altering inactive id1.
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_surf, &id2, 2, 1, 0x99),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_surf, &id2, frame2.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(read_u32_le(&out, CSM_STATS_USAGE_OFFSET), 2);
            assert_eq!(read_u32_le(&out, CSM_STATS_USAGE_FLAG_OFFSET), 1);
            assert_eq!(read_u32_le(&out, CSM_STATS_USAGE_VALUE_OFFSET), 0x99);
            assert_eq!(&out[CSM_STATS_FRAME_OFFSET..CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE], &frame2);
            {
                let map = lock_bindings();
                let buf1 = map
                    .get(&surf_id)
                    .unwrap()
                    .buffers
                    .iter()
                    .find(|b| b.binding_id == id1)
                    .unwrap();
                assert_eq!(
                    &buf1.statistics[CSM_STATS_FRAME_OFFSET..CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE],
                    &frame1_again
                );
            }

            // Disconnect compositor: QueryStatistics still succeeds on active id2.
            conn.disconnect();
            out.fill(0xAA);
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(&out[CSM_STATS_FRAME_OFFSET..CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE], &frame2);

            // UnBind(keep_history=0): drops all buffers while preserving analog_exclusive; Query fails.
            assert_eq!(NtUnBindCompositionSurface(h_surf, 0), STATUS_SUCCESS);
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_surf, out.as_mut_ptr()), STATUS_UNSUCCESSFUL);
            assert!(out.iter().all(|&b| b == 0));
            assert!(lock_bindings().get(&surf_id).is_some_and(|e| e.analog_exclusive && e.buffers.is_empty()));

            assert_eq!(CloseHandle(h_alias_win32), TRUE);
            assert_eq!(CloseHandle(h_alias_dcomp), TRUE);
            assert_eq!(CloseHandle(h_surf), TRUE);
            assert!(!lock_bindings().contains_key(&surf_id));
            assert_eq!(CloseHandle(h_res1), TRUE);
            assert_eq!(CloseHandle(h_res2), TRUE);

            let mut dpkt = [0u8; 24];
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res1]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res2]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            close_kmt_device(ad, dev);
        }
    }

    #[test]
    fn access_rights_foreign_handles_and_checked_guest_memory() {
        unsafe {
            assert!(dconn::connected_peer().is_none());
            let Some((ad, dev)) = open_kmt_device() else {
                return;
            };
            let _conn = ConnGuard::connect();

            let mut page = AlignedPage([0u8; 4096]);
            let (res, h_res) = make_shared_resource(dev, page.0.as_mut_ptr());

            let mut h_ro: HANDLE = null_mut();
            let mut h_wo: HANDLE = null_mut();
            let mut h_rw: HANDLE = null_mut();
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_READ,
                    &mut h_ro,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                dcomp::DCompositionCreateSurfaceHandle(
                    dcomp::COMPOSITIONOBJECT_WRITE,
                    null(),
                    &mut h_wo,
                ),
                S_OK
            );
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    &mut h_rw,
                ),
                STATUS_SUCCESS
            );

            let valid_in = build_buffer_info(h_res, 0, 0, 0, 0, 2, 0x33);
            let mut wo_id = 0u64;
            let mut rw_id = 0u64;
            assert_eq!(
                NtBindCompositionSurface(h_wo, 0, 0, 0, valid_in.as_ptr(), &mut wo_id),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtBindCompositionSurface(h_rw, 0, 0, 0, valid_in.as_ptr(), &mut rw_id),
                STATUS_SUCCESS
            );

            let frame = sample_frame_stats(0x55);
            let mut out = [0xEEu8; CSM_BUFFER_STATS_SIZE];

            // Access rights enforcement: READ(1) vs WRITE(2).
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_ro, 1), STATUS_ACCESS_DENIED);
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_ro, &rw_id, frame.as_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_ro, &rw_id, 1, 1, 42),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_ro, out.as_mut_ptr()), STATUS_UNSUCCESSFUL);
            assert!(out.iter().all(|&b| b == 0));

            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_wo, 1), STATUS_SUCCESS);
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_wo, &wo_id, 2, 1, 77),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_wo, &wo_id, frame.as_ptr()),
                STATUS_SUCCESS
            );
            out.fill(0xEE);
            assert_eq!(
                NtQueryCompositionSurfaceStatistics(h_wo, out.as_mut_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert!(out.iter().all(|&b| b == 0));

            // Foreign and invalid/pseudo handles.
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(ev, 1), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(
                NtSetCompositionSurfaceStatistics(ev, &rw_id, frame.as_ptr()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(ev, &rw_id, 0, 0, 0),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            out.fill(0xEE);
            assert_eq!(
                NtQueryCompositionSurfaceStatistics(ev, out.as_mut_ptr()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert!(out.iter().all(|&b| b == 0));

            for bad_h in [null_mut(), handles::CURRENT_PROCESS, handles::CURRENT_THREAD] {
                assert_eq!(NtSetCompositionSurfaceAnalogExclusive(bad_h, 1), STATUS_INVALID_HANDLE);
                assert_eq!(
                    NtSetCompositionSurfaceStatistics(bad_h, &rw_id, frame.as_ptr()),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(
                    NtSetCompositionSurfaceBufferUsage(bad_h, &rw_id, 0, 0, 0),
                    STATUS_INVALID_HANDLE
                );
                out.fill(0xEE);
                assert_eq!(
                    NtQueryCompositionSurfaceStatistics(bad_h, out.as_mut_ptr()),
                    STATUS_INVALID_HANDLE
                );
                assert!(out.iter().all(|&b| b == 0));
            }

            // Checked guest memory: guard pages, read-only pages, and unaligned buffers.
            let guard_pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!guard_pair.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    guard_pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
                as *mut u8;
            assert!(!ro_page.is_null());
            assert_eq!(
                VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            assert_eq!(NtSetCompositionSurfaceAnalogExclusive(h_rw, 1), STATUS_SUCCESS);

            // Unaligned 8-byte binding_id, 32-byte stats input, and 64-byte stats output.
            let mut u_id = [0x6Bu8; 10];
            u_id[1..9].copy_from_slice(&rw_id.to_le_bytes());
            let mut u_in = [0x5Au8; CSM_FRAME_STATS_SIZE + 2];
            u_in[1..1 + CSM_FRAME_STATS_SIZE].copy_from_slice(&frame);
            let mut u_out = [0x7Cu8; CSM_BUFFER_STATS_SIZE + 2];

            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_rw, u_id.as_ptr().add(1).cast(), 2, 1, 0xCAFE_BABE),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(
                    h_rw,
                    u_id.as_ptr().add(1).cast(),
                    u_in.as_ptr().add(1),
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtQueryCompositionSurfaceStatistics(h_rw, u_out.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            assert_eq!((u_out[0], u_out[CSM_BUFFER_STATS_SIZE + 1]), (0x7C, 0x7C));
            assert_eq!(read_u32_le(&u_out[1..], CSM_STATS_USAGE_OFFSET), 2);
            assert_eq!(read_u32_le(&u_out[1..], CSM_STATS_USAGE_FLAG_OFFSET), 1);
            assert_eq!(read_u32_le(&u_out[1..], CSM_STATS_USAGE_VALUE_OFFSET), 0xCAFE_BABE);
            assert_eq!(
                &u_out[1 + CSM_STATS_FRAME_OFFSET..1 + CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE],
                &frame
            );

            // Boundary-exact reads and writes at the end of the writable page before PAGE_NOACCESS.
            // Test each boundary pointer separately so the 8-byte id and 32-byte stats do not overlap.
            let edge_id = guard_pair.add(PAGE_STRIDE - 8);
            std::ptr::copy_nonoverlapping(rw_id.to_le_bytes().as_ptr(), edge_id, 8);
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(h_rw, edge_id.cast(), 1, 1, 0x1010),
                STATUS_SUCCESS
            );
            let frame_edge = sample_frame_stats(0x77);
            let edge_in = guard_pair.add(PAGE_STRIDE - CSM_FRAME_STATS_SIZE);
            std::ptr::copy_nonoverlapping(frame_edge.as_ptr(), edge_in, CSM_FRAME_STATS_SIZE);
            assert_eq!(
                NtSetCompositionSurfaceStatistics(h_rw, &rw_id, edge_in),
                STATUS_SUCCESS
            );
            let edge_out = guard_pair.add(PAGE_STRIDE - CSM_BUFFER_STATS_SIZE);
            assert_eq!(NtQueryCompositionSurfaceStatistics(h_rw, edge_out), STATUS_SUCCESS);
            let mut edge_copy = [0u8; CSM_BUFFER_STATS_SIZE];
            std::ptr::copy_nonoverlapping(edge_out, edge_copy.as_mut_ptr(), CSM_BUFFER_STATS_SIZE);
            assert_eq!(read_u32_le(&edge_copy, CSM_STATS_USAGE_OFFSET), 1);
            assert_eq!(read_u32_le(&edge_copy, CSM_STATS_USAGE_FLAG_OFFSET), 1);
            assert_eq!(read_u32_le(&edge_copy, CSM_STATS_USAGE_VALUE_OFFSET), 0x1010);
            assert_eq!(
                &edge_copy[CSM_STATS_FRAME_OFFSET..CSM_STATS_FRAME_OFFSET + CSM_FRAME_STATS_SIZE],
                &frame_edge
            );

            // Straddling into PAGE_NOACCESS and unwritable/NULL outputs override earlier status.
            assert_eq!(
                NtQueryCompositionSurfaceStatistics(null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtQueryCompositionSurfaceStatistics(null_mut(), ro_page),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryCompositionSurfaceStatistics(h_rw, guard_pair.add(PAGE_STRIDE - 32)),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(
                    h_rw,
                    guard_pair.add(PAGE_STRIDE - 4).cast(),
                    frame.as_ptr(),
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtSetCompositionSurfaceStatistics(
                    h_rw,
                    &rw_id,
                    guard_pair.add(PAGE_STRIDE - 16),
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtSetCompositionSurfaceBufferUsage(
                    h_rw,
                    guard_pair.add(PAGE_STRIDE - 4).cast(),
                    0,
                    0,
                    0,
                ),
                STATUS_ACCESS_VIOLATION
            );

            assert_eq!(CloseHandle(ev), TRUE);
            assert_eq!(CloseHandle(h_rw), TRUE);
            assert_eq!(CloseHandle(h_wo), TRUE);
            assert_eq!(CloseHandle(h_ro), TRUE);
            assert_eq!(CloseHandle(h_res), TRUE);
            assert_eq!(VirtualFree(ro_page.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(guard_pair.cast(), 0, MEM_RELEASE), TRUE);

            let mut dpkt = [0u8; 24];
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            close_kmt_device(ad, dev);
        }
    }
}
