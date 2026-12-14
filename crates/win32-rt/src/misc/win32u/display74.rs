//! Verified guest-local `NtDxgk*` adapter process enumeration and single-plane
//! MPO query syscalls for `win32u.dll` (`win32u::display74`).
//!
//! # Implemented exports (3)
//! - `win32u!NtDxgkEnumProcesses(desc: *mut u8) -> NTSTATUS`
//!   (`D3DKMT_ENUMPROCESSES`, 24 B)
//! - `win32u!NtDxgkGetProcessList(desc: *mut u8) -> NTSTATUS`
//!   (`D3DKMT_GETPROCESSLIST`, 24 B)
//! - `win32u!NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc: *mut u8) -> NTSTATUS`
//!   (`D3DKMT_CHECKMULTIPLANEOVERLAYSUPPORT3`, 48 B)
//!
//! # Primary factual ABI & behavior evidence (read-only static PE inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `dxgkrnl.sys`
//! (`ImageBase 0x1c0000000`) and `db/wine12_exports.tsv`:
//! - `dxgkrnl.sys!NtDxgkEnumProcesses` (RVA `0x3b7790..0x3b7b85`):
//!   - 1-arg `(D3DKMT_ENUMPROCESSES *) -> NTSTATUS`; preserves `LastError`.
//!   - Captures 24 bytes (`0x18`): `AdapterLuid` (`u64` at `+0x00`),
//!     `pProcessIds` (`*mut u32` at `+0x08`), `Count` (`usize` InOut at `+0x10`).
//!   - Resolves `AdapterLuid` via `0x4034c` (`STATUS_INVALID_PARAMETER` on miss),
//!     requires render core (`+0xc30`) and `Count <= 0x3fffffff` (`0x3b78ee`).
//!   - Reads `ADAPTER_RENDER::m_ProcessList` (`+0x128`) and `m_NumProcesses`
//!     (`+0x138`, populated on `OpenAdapter` `0x2caa68` and `CreateDevice`
//!     `0x366744`, unlinked on teardown `0x2d2ef0`).
//!   - If `pProcessIds == NULL` or `Count < m_NumProcesses`, writes `m_NumProcesses`
//!     as `u64` to `+0x10` and returns `STATUS_BUFFER_TOO_SMALL` (`0xc0000023`).
//!   - Otherwise writes 32-bit PIDs to `pProcessIds`, writes written count (`u64`)
//!     to `+0x10`, and returns `STATUS_SUCCESS`. Any user read/write fault returns
//!     `STATUS_INVALID_PARAMETER` (`0xc000000d`).
//! - `dxgkrnl.sys!NtDxgkGetProcessList` (RVA `0x1a1d00..0x1a2507`, helper
//!   `0x19184c..0x1919bf`):
//!   - 1-arg `(D3DKMT_GETPROCESSLIST *) -> NTSTATUS`; preserves `LastError`.
//!   - Captures 24 bytes (`0x18`): `AdapterLuid` (`u64` at `+0x00`),
//!     `DesiredAccess` (`u32` at `+0x08`), `Count` (`u32` InOut at `+0x0c`),
//!     `pProcessList` (`*mut HANDLE` at `+0x10`).
//!   - Requires `DesiredAccess == 0x400` (`PROCESS_QUERY_INFORMATION`, `0x1a1f46`),
//!     then resolves live active render adapter by `AdapterLuid`.
//!   - In `0x19184c`: if `m_NumProcesses > Count` or `pProcessList == NULL`,
//!     writes `m_NumProcesses` (`u32`) to `+0x0c` and returns
//!     `STATUS_BUFFER_TOO_SMALL` (`0xc0000023`).
//!   - Otherwise opens a `PROCESS_QUERY_INFORMATION` (`0x400`) process `HANDLE`
//!     only for attached processes with render initialization (`+0x6d`, set in
//!     `CreateDevice` -> `0x366c4c`), writes opened count to `+0x0c`, copies
//!     handles to `pProcessList`, and closes opened handles on write fault
//!     (`STATUS_INVALID_PARAMETER`).
//! - `dxgkrnl.sys!NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport`
//!   (RVA `0x3e2db0..0x3e35f3`, helpers `0x183b0`, `0x2e86e8`, `0x398058`):
//!   - 1-arg `(D3DKMT_CHECKMULTIPLANEOVERLAYSUPPORT3 *) -> NTSTATUS`; preserves
//!     `LastError`.
//!   - Captures 48 bytes (`0x30`): `hDevice` (`u32` at `+0x04`), `PlaneCount`
//!     (`u32` at `+0x08`), `ppOverlayPlanes` (`+0x10`), `PostCompositionCount`
//!     (`u32` at `+0x18`), outputs `Supported` (`+0x28`) and `ReturnInfo`
//!     (`+0x2c`).
//!   - Requires `PlaneCount == 1`, `PostCompositionCount == 0`, readable
//!     `ppOverlayPlanes[0]` (8 B) -> `D3DKMT_CHECK_MULTIPLANE_OVERLAY_PLANE3`
//!     (32 B) -> `D3DKMT_MULTIPLANE_OVERLAY_ATTRIBUTES3` (88 B), and
//!     `(Attributes.Flags & 0x4) != 0` (`0x3e311c`).
//!   - Resolves `hDevice` in the current process (`0xc0d0`) and acquires device
//!     access (`0x183b0`: `STATUS_DEVICE_REMOVED` `0xc00002b6` if stopped/removed).
//!   - On non-MPO adapters (`0x398058` returns false -> `0x2e96ae`), writes
//!     `Supported = 0` and `ReturnInfo = 0` at `+0x28..+0x30` and returns
//!     `STATUS_SUCCESS`.
//!
//! # Documented limits
//! - Single-process guest runtime: `NtDxgkEnumProcesses` and
//!   `NtDxgkGetProcessList` observe only the current guest process's live KMT
//!   adapter handles (`super::adapter`) and live KMT devices (`super::kmt`) for
//!   the active guest DXGI adapter LUID (`crate::dxgi::adapter`), with no
//!   cross-process enumeration or host driver state.
//! - `NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport` matches the runtime's
//!   single-plane guest display stack (`IDXGIOutput::SupportsOverlays() == FALSE`,
//!   same as `kmtpresent::NtGdiDdDDICheckMultiPlaneOverlaySupport3`).
//! - Remaining `NtDxgk*` rows in `db/wine12_exports.tsv` intentionally left
//!   untouched: `NtDxgkDispMgrOperation` (requires `DispMgr` object + ALPC
//!   session broker), `NtDxgkDisplayMuxSwitch{Prepare,Execute,Finish}` (ACPI
//!   mux hardware/DDI), `NtDxgkDisplayPortOperation` (admin/system token + DP
//!   hardware AUX), `NtDxgkIsFeatureEnabled` (KMD feature-staging table),
//!   `NtDxgk{Get,Set}Properties` (DWM-gated / unconsumed process flags /
//!   `PresentStatsDwm2`), `NtDxgkCancelPresents` / `NtDxgk*HwQueue` /
//!   `NtDxgk*Doorbell` / `NtDxgk*NativeFence` / `NtDxgk*TrackedWorkload` /
//!   `NtDxgk{Pin,Unpin}Resources` / `NtDxgkDuplicateHandle` (no guest producers
//!   or outside display/adapter query scope), and `NtDxgk*Vail*` (remote/VM).

use super::{adapter, kmt};
use crate::dxgi::adapter as dxgi;
use crate::handles;
use crate::kernel32::{memory, process};
use crate::ntdll::{
    STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS,
};
use crate::teb;
use crate::types::{FALSE, HANDLE, NTSTATUS};
use crate::user32::guest;

const ENUM_PROCESSES_SIZE: usize = 24;
const GET_PROCESS_LIST_SIZE: usize = 24;
const CHECK_SINGLE_MPO_SIZE: usize = 48;
const MPO_PLANE3_SIZE: usize = 32;
const MPO_ATTRS3_SIZE: usize = 88;

const MAX_ENUM_PROCESSES: usize = 0x3fff_ffff;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
const MPO_SINGLE_PLANE_FLAG: u32 = 0x4;

#[inline]
fn finish(result: Result<(), NTSTATUS>) -> NTSTATUS {
    result.err().unwrap_or(STATUS_SUCCESS)
}

unsafe fn read_guest<const N: usize>(ptr: *const u8) -> Result<[u8; N], NTSTATUS> {
    if !guest::valid(ptr as usize, N, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut buf = [0u8; N];
    memory::read_guest_io_bytes(ptr, &mut buf).map_err(|_| STATUS_INVALID_PARAMETER)?;
    Ok(buf)
}

unsafe fn write_guest(ptr: *mut u8, bytes: &[u8]) -> Result<(), NTSTATUS> {
    if !guest::valid(ptr as usize, bytes.len(), true) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    memory::write_guest_io_bytes(ptr, bytes).map_err(|_| STATUS_INVALID_PARAMETER)
}

#[inline]
fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

#[inline]
fn read_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

fn validate_active_luid(luid: u64) -> Result<(), NTSTATUS> {
    let current = dxgi::adapter_luid();
    if luid == 0 || current == 0 || luid != current {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn enum_processes(desc: *mut u8) -> Result<(), NTSTATUS> {
    let raw = read_guest::<ENUM_PROCESSES_SIZE>(desc)?;
    let luid = read_u64(&raw, 0);
    let out_pids = read_u64(&raw, 8) as usize as *mut u8;
    let capacity = read_u64(&raw, 16) as usize;

    validate_active_luid(luid)?;
    if capacity > MAX_ENUM_PROCESSES {
        return Err(STATUS_INVALID_PARAMETER);
    }

    let attached = adapter::has_open_luid(luid) || kmt::has_device_for_luid(luid);
    let total = u64::from(attached);

    if out_pids.is_null() || capacity < total as usize {
        write_guest(desc.add(16), &total.to_le_bytes())?;
        return Err(STATUS_BUFFER_TOO_SMALL);
    }

    if attached {
        let pid = process::GetCurrentProcessId();
        write_guest(out_pids, &pid.to_le_bytes())?;
    }
    write_guest(desc.add(16), &total.to_le_bytes())
}

/// Enumerates process IDs attached to the active guest render adapter by LUID
/// (`D3DKMT_ENUMPROCESSES`, 24 B).
pub unsafe extern "win64" fn NtDxgkEnumProcesses(desc: *mut u8) -> NTSTATUS {
    finish(enum_processes(desc))
}

unsafe fn get_process_list(desc: *mut u8) -> Result<(), NTSTATUS> {
    let raw = read_guest::<GET_PROCESS_LIST_SIZE>(desc)?;
    let luid = read_u64(&raw, 0);
    let desired_access = read_u32(&raw, 8);
    let capacity = read_u32(&raw, 12);
    let out_handles = read_u64(&raw, 16) as usize as *mut u8;

    if desired_access != PROCESS_QUERY_INFORMATION {
        return Err(STATUS_INVALID_PARAMETER);
    }
    validate_active_luid(luid)?;

    let render_ready = kmt::has_device_for_luid(luid);
    let attached = render_ready || adapter::has_open_luid(luid);
    let total = u32::from(attached);

    if out_handles.is_null() || capacity < total {
        write_guest(desc.add(12), &total.to_le_bytes())?;
        return Err(STATUS_BUFFER_TOO_SMALL);
    }

    if !render_ready {
        write_guest(desc.add(12), &0u32.to_le_bytes())?;
        return Ok(());
    }

    if ((out_handles as usize) < desc.add(GET_PROCESS_LIST_SIZE) as usize
        && (out_handles as usize).saturating_add(8) > desc as usize)
        || !guest::valid(desc.add(12) as usize, 4, true)
        || !guest::valid(out_handles as usize, std::mem::size_of::<HANDLE>(), true)
    {
        return Err(STATUS_INVALID_PARAMETER);
    }

    let saved_err = teb::last_error();
    let handle = process::OpenProcess(
        PROCESS_QUERY_INFORMATION,
        FALSE,
        process::GetCurrentProcessId(),
    );
    teb::set_last_error(saved_err);
    if handle.is_null() {
        return Err(STATUS_NO_MEMORY);
    }

    let h_bytes = (handle as usize as u64).to_le_bytes();
    if write_guest(out_handles, &h_bytes).is_err()
        || write_guest(desc.add(12), &1u32.to_le_bytes()).is_err()
    {
        let _ = handles::close(handle);
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(())
}

/// Opens `PROCESS_QUERY_INFORMATION` (`0x400`) process handles for processes
/// with active render-device state on the guest adapter (`D3DKMT_GETPROCESSLIST`,
/// 24 B).
pub unsafe extern "win64" fn NtDxgkGetProcessList(desc: *mut u8) -> NTSTATUS {
    finish(get_process_list(desc))
}

unsafe fn check_single_plane_mpo(desc: *mut u8) -> Result<(), NTSTATUS> {
    let raw = read_guest::<CHECK_SINGLE_MPO_SIZE>(desc)?;
    let h_device = read_u32(&raw, 4);
    let plane_count = read_u32(&raw, 8);
    let pp_planes = read_u64(&raw, 16) as usize as *const u8;
    let post_comp_count = read_u32(&raw, 24);

    if plane_count != 1 || post_comp_count != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }

    let plane_ptr_bytes = read_guest::<8>(pp_planes)?;
    let plane_ptr = read_u64(&plane_ptr_bytes, 0) as usize as *const u8;
    let plane = read_guest::<MPO_PLANE3_SIZE>(plane_ptr)?;
    let attrs_ptr = read_u64(&plane, 24) as usize as *const u8;
    let attrs = read_guest::<MPO_ATTRS3_SIZE>(attrs_ptr)?;
    let flags = read_u32(&attrs, 0);
    if (flags & MPO_SINGLE_PLANE_FLAG) == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }

    {
        let table = kmt::registry();
        table.device(h_device)?;
    }

    // Single-plane guest display stack reports Supported = FALSE, ReturnInfo = 0
    // (matches dxgkrnl.sys 0x2e875a..0x2e96cb when adapter MPO support is false).
    write_guest(desc.add(40), &[0u8; 8])
}

/// Queries single-plane multiplane overlay support for a live guest KMT device
/// (`D3DKMT_CHECKMULTIPLANEOVERLAYSUPPORT3`, 48 B).
pub unsafe extern "win64" fn NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(
    desc: *mut u8,
) -> NTSTATUS {
    finish(check_single_plane_mpo(desc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads;
    use crate::types::TRUE;
    use std::ptr::null_mut;

    const STATUS_DEVICE_REMOVED: NTSTATUS = 0xc000_02b6u32 as i32;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    unsafe fn open_adapter(luid: u64) -> u32 {
        let mut desc = [0u8; 12];
        desc[0..8].copy_from_slice(&luid.to_le_bytes());
        assert_eq!(adapter::open_from_luid(desc.as_mut_ptr()), STATUS_SUCCESS);
        u32::from_le_bytes(desc[8..12].try_into().unwrap())
    }

    unsafe fn close_adapter(h_adapter: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter((&h_adapter as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn create_device(h_adapter: u32) -> u32 {
        let mut desc = [0u8; 64];
        desc[0..4].copy_from_slice(&h_adapter.to_le_bytes());
        assert_eq!(kmt::NtGdiDdDDICreateDevice(desc.as_mut_ptr()), STATUS_SUCCESS);
        u32::from_le_bytes(desc[12..16].try_into().unwrap())
    }

    unsafe fn destroy_device(h_device: u32) {
        assert_eq!(
            kmt::NtGdiDdDDIDestroyDevice((&h_device as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    #[test]
    fn enum_processes_validates_inputs_and_tracks_adapter_and_device_lifecycle() {
        unsafe {
            teb::set_last_error(0x7401);
            assert_eq!(NtDxgkEnumProcesses(null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                NtDxgkEnumProcesses(0x100usize as *mut u8),
                STATUS_INVALID_PARAMETER
            );

            let mut raw = [0xabu8; 26];
            let desc = raw.as_mut_ptr().add(1);
            // Zero and unknown LUIDs fail without modifying Count.
            desc.cast::<u64>().write_unaligned(0);
            desc.add(8).cast::<u64>().write_unaligned(0);
            desc.add(16).cast::<u64>().write_unaligned(0x1234_5678);
            assert_eq!(NtDxgkEnumProcesses(desc), STATUS_INVALID_PARAMETER);
            assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 0x1234_5678);

            let luid = dxgi::adapter_luid();
            if luid == 0 {
                assert_eq!((raw[0], raw[25]), (0xab, 0xab));
                assert_eq!(teb::last_error(), 0x7401);
                return;
            }

            desc.cast::<u64>().write_unaligned(luid ^ 0x55aa);
            assert_eq!(NtDxgkEnumProcesses(desc), STATUS_INVALID_PARAMETER);
            assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 0x1234_5678);

            // Count > 0x3fff_ffff is rejected before touching outputs.
            desc.cast::<u64>().write_unaligned(luid);
            desc.add(16).cast::<u64>().write_unaligned(0x4000_0000);
            assert_eq!(NtDxgkEnumProcesses(desc), STATUS_INVALID_PARAMETER);
            assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 0x4000_0000);

            let clean_start =
                !adapter::has_open_luid(luid) && !kmt::has_device_for_luid(luid);
            let mut pids_raw = [0xcdu8; 10];
            let pids = pids_raw.as_mut_ptr().add(1);
            if clean_start {
                // NULL pProcessIds returns BUFFER_TOO_SMALL even when count is 0.
                desc.add(8).cast::<u64>().write_unaligned(0);
                desc.add(16).cast::<u64>().write_unaligned(99);
                assert_eq!(NtDxgkEnumProcesses(desc), STATUS_BUFFER_TOO_SMALL);
                assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 0);

                // Non-NULL buffer with 0 capacity succeeds when detached.
                desc.add(8).cast::<u64>().write_unaligned(pids as usize as u64);
                desc.add(16).cast::<u64>().write_unaligned(0);
                assert_eq!(NtDxgkEnumProcesses(desc), STATUS_SUCCESS);
                assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 0);
                assert_eq!(pids_raw, [0xcd; 10]);
            }

            // Open adapter -> current PID is enumerated.
            let h_adapter = open_adapter(luid);
            desc.add(8).cast::<u64>().write_unaligned(0);
            desc.add(16).cast::<u64>().write_unaligned(0);
            assert_eq!(NtDxgkEnumProcesses(desc), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 1);

            pids_raw.fill(0xcd);
            desc.add(8).cast::<u64>().write_unaligned(pids as usize as u64);
            desc.add(16).cast::<u64>().write_unaligned(0);
            assert_eq!(NtDxgkEnumProcesses(desc), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 1);
            assert_eq!(pids_raw, [0xcd; 10]);

            desc.add(16).cast::<u64>().write_unaligned(2);
            assert_eq!(NtDxgkEnumProcesses(desc), STATUS_SUCCESS);
            assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 1);
            assert_eq!(
                pids.cast::<u32>().read_unaligned(),
                process::GetCurrentProcessId()
            );
            assert_eq!(pids.add(4).cast::<u32>().read_unaligned(), 0xcdcd_cdcd);
            assert_eq!((pids_raw[0], pids_raw[9]), (0xcd, 0xcd));

            // Read-only descriptor and read-only PID buffer fail cleanly.
            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let ro_desc = ro_page.cast::<u8>();
            ro_desc.cast::<u64>().write_unaligned(luid);
            ro_desc.add(8).cast::<u64>().write_unaligned(pids as usize as u64);
            ro_desc.add(16).cast::<u64>().write_unaligned(1);
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            assert_eq!(NtDxgkEnumProcesses(ro_desc), STATUS_INVALID_PARAMETER);

            desc.add(8).cast::<u64>().write_unaligned(ro_page as usize as u64);
            desc.add(16).cast::<u64>().write_unaligned(1);
            assert_eq!(NtDxgkEnumProcesses(desc), STATUS_INVALID_PARAMETER);
            assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 1);
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);

            // Live device keeps process attached even after adapter handle closes.
            let h_device = create_device(h_adapter);
            close_adapter(h_adapter);
            pids_raw.fill(0xcd);
            desc.add(8).cast::<u64>().write_unaligned(pids as usize as u64);
            desc.add(16).cast::<u64>().write_unaligned(2);
            assert_eq!(NtDxgkEnumProcesses(desc), STATUS_SUCCESS);
            assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 1);
            assert_eq!(
                pids.cast::<u32>().read_unaligned(),
                process::GetCurrentProcessId()
            );

            destroy_device(h_device);
            if clean_start {
                desc.add(8).cast::<u64>().write_unaligned(pids as usize as u64);
                desc.add(16).cast::<u64>().write_unaligned(2);
                assert_eq!(NtDxgkEnumProcesses(desc), STATUS_SUCCESS);
                assert_eq!(desc.add(16).cast::<u64>().read_unaligned(), 0);
            }
            assert_eq!((raw[0], raw[25]), (0xab, 0xab));
            assert_eq!(teb::last_error(), 0x7401);
        }
    }

    #[test]
    fn get_process_list_enforces_access_and_opens_real_handles_for_render_devices() {
        unsafe {
            teb::set_last_error(0x7402);
            assert_eq!(NtDxgkGetProcessList(null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                NtDxgkGetProcessList(0x200usize as *mut u8),
                STATUS_INVALID_PARAMETER
            );

            let luid = dxgi::adapter_luid();
            if luid == 0 {
                assert_eq!(teb::last_error(), 0x7402);
                return;
            }

            let mut raw = [0x5au8; 26];
            let desc = raw.as_mut_ptr().add(1);
            let mut handles_raw = [0x3cu8; 18];
            let handles_out = handles_raw.as_mut_ptr().add(1);

            // Any DesiredAccess other than PROCESS_QUERY_INFORMATION (0x400) fails.
            for bad_access in [0u32, 0x1000, 0x0401, 0x001f_ffff] {
                desc.cast::<u64>().write_unaligned(luid);
                desc.add(8).cast::<u32>().write_unaligned(bad_access);
                desc.add(12).cast::<u32>().write_unaligned(0x7777);
                desc.add(16)
                    .cast::<u64>()
                    .write_unaligned(handles_out as usize as u64);
                assert_eq!(NtDxgkGetProcessList(desc), STATUS_INVALID_PARAMETER);
                assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 0x7777);
            }

            // Unknown LUID fails.
            desc.cast::<u64>().write_unaligned(luid ^ 0x1234);
            desc.add(8)
                .cast::<u32>()
                .write_unaligned(PROCESS_QUERY_INFORMATION);
            desc.add(12).cast::<u32>().write_unaligned(1);
            assert_eq!(NtDxgkGetProcessList(desc), STATUS_INVALID_PARAMETER);

            let clean_start =
                !adapter::has_open_luid(luid) && !kmt::has_device_for_luid(luid);
            desc.cast::<u64>().write_unaligned(luid);
            if clean_start {
                desc.add(12).cast::<u32>().write_unaligned(5);
                desc.add(16).cast::<u64>().write_unaligned(0);
                assert_eq!(NtDxgkGetProcessList(desc), STATUS_BUFFER_TOO_SMALL);
                assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 0);

                desc.add(12).cast::<u32>().write_unaligned(0);
                desc.add(16)
                    .cast::<u64>()
                    .write_unaligned(handles_out as usize as u64);
                assert_eq!(NtDxgkGetProcessList(desc), STATUS_SUCCESS);
                assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 0);
                assert_eq!(handles_raw, [0x3c; 18]);
            }

            // Adapter open without render device: size probe reports 1, fill reports 0.
            let h_adapter = open_adapter(luid);
            if !kmt::has_device_for_luid(luid) {
                desc.add(12).cast::<u32>().write_unaligned(0);
                desc.add(16).cast::<u64>().write_unaligned(0);
                assert_eq!(NtDxgkGetProcessList(desc), STATUS_BUFFER_TOO_SMALL);
                assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 1);

                handles_raw.fill(0x3c);
                desc.add(12).cast::<u32>().write_unaligned(2);
                desc.add(16)
                    .cast::<u64>()
                    .write_unaligned(handles_out as usize as u64);
                assert_eq!(NtDxgkGetProcessList(desc), STATUS_SUCCESS);
                assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 0);
                assert_eq!(handles_raw, [0x3c; 18]);
            }

            // Create device -> GetProcessList opens a real closeable process HANDLE.
            let h_device = create_device(h_adapter);
            handles_raw.fill(0x3c);
            desc.add(12).cast::<u32>().write_unaligned(0);
            desc.add(16)
                .cast::<u64>()
                .write_unaligned(handles_out as usize as u64);
            assert_eq!(NtDxgkGetProcessList(desc), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 1);
            assert_eq!(handles_raw, [0x3c; 18]);

            desc.add(12).cast::<u32>().write_unaligned(2);
            assert_eq!(NtDxgkGetProcessList(desc), STATUS_SUCCESS);
            assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 1);
            let h_proc = handles_out.cast::<u64>().read_unaligned() as usize as HANDLE;
            assert!(!h_proc.is_null());
            assert_ne!(h_proc, handles::CURRENT_PROCESS);
            assert_eq!(
                process::GetProcessId(h_proc),
                process::GetCurrentProcessId()
            );
            assert_eq!(
                handles_out.add(8).cast::<u64>().read_unaligned(),
                0x3c3c_3c3c_3c3c_3c3c
            );
            assert_eq!((handles_raw[0], handles_raw[17]), (0x3c, 0x3c));
            assert_eq!(threads::CloseHandle(h_proc), TRUE);
            assert_eq!(threads::CloseHandle(h_proc), FALSE);
            teb::set_last_error(0x7402);

            // Read-only handle output buffer fails cleanly without mutating Count.
            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            desc.add(12).cast::<u32>().write_unaligned(2);
            desc.add(16)
                .cast::<u64>()
                .write_unaligned(ro_page as usize as u64);
            assert_eq!(NtDxgkGetProcessList(desc), STATUS_INVALID_PARAMETER);
            assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 2);
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);

            // Closing adapter while device remains alive still yields a handle.
            close_adapter(h_adapter);
            handles_raw.fill(0x3c);
            desc.add(12).cast::<u32>().write_unaligned(1);
            desc.add(16)
                .cast::<u64>()
                .write_unaligned(handles_out as usize as u64);
            assert_eq!(NtDxgkGetProcessList(desc), STATUS_SUCCESS);
            assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 1);
            let h_proc2 = handles_out.cast::<u64>().read_unaligned() as usize as HANDLE;
            assert!(!h_proc2.is_null());
            assert_eq!(
                process::GetProcessId(h_proc2),
                process::GetCurrentProcessId()
            );
            assert_eq!(threads::CloseHandle(h_proc2), TRUE);

            destroy_device(h_device);
            if clean_start {
                desc.add(12).cast::<u32>().write_unaligned(1);
                assert_eq!(NtDxgkGetProcessList(desc), STATUS_SUCCESS);
                assert_eq!(desc.add(12).cast::<u32>().read_unaligned(), 0);
            }
            assert_eq!((raw[0], raw[25]), (0x5a, 0x5a));
            assert_eq!(teb::last_error(), 0x7402);
        }
    }

    #[test]
    fn check_single_plane_mpo_validates_nested_buffers_flags_and_device_lifecycle() {
        unsafe {
            teb::set_last_error(0x7403);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(0x300usize as *mut u8),
                STATUS_INVALID_PARAMETER
            );

            let luid = dxgi::adapter_luid();
            if luid == 0 {
                assert_eq!(teb::last_error(), 0x7403);
                return;
            }

            let h_adapter = open_adapter(luid);
            let h_device = create_device(h_adapter);

            // Unaligned nested structs with guard bytes.
            let mut attrs_raw = [0x11u8; MPO_ATTRS3_SIZE + 2];
            let attrs = attrs_raw.as_mut_ptr().add(1);
            attrs.cast::<u32>().write_unaligned(MPO_SINGLE_PLANE_FLAG);

            let mut plane_raw = [0x22u8; MPO_PLANE3_SIZE + 2];
            let plane = plane_raw.as_mut_ptr().add(1);
            plane.cast::<u32>().write_unaligned(0);
            plane.add(16).cast::<u32>().write_unaligned(0);
            plane.add(24).cast::<u64>().write_unaligned(attrs as usize as u64);

            let mut ptrs_raw = [0x33u8; 10];
            let ptrs = ptrs_raw.as_mut_ptr().add(1);
            ptrs.cast::<u64>().write_unaligned(plane as usize as u64);

            let mut desc_raw = [0x44u8; CHECK_SINGLE_MPO_SIZE + 2];
            let desc = desc_raw.as_mut_ptr().add(1);
            let reset_desc = |d: *mut u8, dev: u32, pcount: u32, pp: u64, post: u32| {
                d.cast::<u32>().write_unaligned(0);
                d.add(4).cast::<u32>().write_unaligned(dev);
                d.add(8).cast::<u32>().write_unaligned(pcount);
                d.add(16).cast::<u64>().write_unaligned(pp);
                d.add(24).cast::<u32>().write_unaligned(post);
                d.add(32).cast::<u64>().write_unaligned(0);
                d.add(40).cast::<u32>().write_unaligned(0xdead_beef);
                d.add(44).cast::<u32>().write_unaligned(0xcafe_babe);
            };

            // Invalid PlaneCount (0, 2) and PostCompositionCount (1).
            for (pcount, post) in [(0u32, 0u32), (2, 0), (1, 1)] {
                reset_desc(desc, h_device, pcount, ptrs as usize as u64, post);
                assert_eq!(
                    NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(desc.add(40).cast::<u32>().read_unaligned(), 0xdead_beef);
                assert_eq!(desc.add(44).cast::<u32>().read_unaligned(), 0xcafe_babe);
            }

            // NULL nested pointers fail cleanly.
            reset_desc(desc, h_device, 1, 0, 0);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                STATUS_INVALID_PARAMETER
            );
            ptrs.cast::<u64>().write_unaligned(0);
            reset_desc(desc, h_device, 1, ptrs as usize as u64, 0);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                STATUS_INVALID_PARAMETER
            );
            ptrs.cast::<u64>().write_unaligned(plane as usize as u64);
            plane.add(24).cast::<u64>().write_unaligned(0);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                STATUS_INVALID_PARAMETER
            );
            plane.add(24).cast::<u64>().write_unaligned(attrs as usize as u64);

            // Inaccessible pPlaneAttributes page fails cleanly.
            let no_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
            assert!(!no_page.is_null());
            plane
                .add(24)
                .cast::<u64>()
                .write_unaligned(no_page as usize as u64);
            reset_desc(desc, h_device, 1, ptrs as usize as u64, 0);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(VirtualFree(no_page, 0, MEM_RELEASE), TRUE);
            plane.add(24).cast::<u64>().write_unaligned(attrs as usize as u64);

            // Missing required flag bit 0x4 fails cleanly.
            for bad_flags in [0u32, 0x1, 0x2, 0x3] {
                attrs.cast::<u32>().write_unaligned(bad_flags);
                reset_desc(desc, h_device, 1, ptrs as usize as u64, 0);
                assert_eq!(
                    NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(desc.add(40).cast::<u32>().read_unaligned(), 0xdead_beef);
            }

            // Invalid hDevice fails cleanly.
            attrs.cast::<u32>().write_unaligned(MPO_SINGLE_PLANE_FLAG);
            reset_desc(desc, 0, 1, ptrs as usize as u64, 0);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                STATUS_INVALID_PARAMETER
            );
            reset_desc(desc, h_device ^ 0x40, 1, ptrs as usize as u64, 0);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                STATUS_INVALID_PARAMETER
            );

            // Positive single-plane query clears Supported and ReturnInfo to 0.
            for good_flags in [MPO_SINGLE_PLANE_FLAG, 0x7] {
                attrs.cast::<u32>().write_unaligned(good_flags);
                reset_desc(desc, h_device, 1, ptrs as usize as u64, 0);
                assert_eq!(
                    NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                    STATUS_SUCCESS
                );
                assert_eq!(desc.add(40).cast::<u32>().read_unaligned(), 0);
                assert_eq!(desc.add(44).cast::<u32>().read_unaligned(), 0);
            }

            // Read-only descriptor fails when writing Supported/ReturnInfo.
            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let ro_desc = ro_page.cast::<u8>();
            reset_desc(ro_desc, h_device, 1, ptrs as usize as u64, 0);
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(ro_desc),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);

            // Marked-as-error device returns STATUS_DEVICE_REMOVED without writing outputs.
            let mark = [h_device, 0x8000_0000u32];
            assert_eq!(
                kmt::NtGdiDdDDIMarkDeviceAsError(mark.as_ptr().cast()),
                STATUS_SUCCESS
            );
            reset_desc(desc, h_device, 1, ptrs as usize as u64, 0);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                STATUS_DEVICE_REMOVED
            );
            assert_eq!(desc.add(40).cast::<u32>().read_unaligned(), 0xdead_beef);
            assert_eq!(desc.add(44).cast::<u32>().read_unaligned(), 0xcafe_babe);

            // Destroyed device returns STATUS_INVALID_PARAMETER.
            destroy_device(h_device);
            close_adapter(h_adapter);
            reset_desc(desc, h_device, 1, ptrs as usize as u64, 0);
            assert_eq!(
                NtDxgkCheckSinglePlaneForMultiPlaneOverlaySupport(desc),
                STATUS_INVALID_PARAMETER
            );

            assert_eq!((desc_raw[0], desc_raw[CHECK_SINGLE_MPO_SIZE + 1]), (0x44, 0x44));
            assert_eq!((plane_raw[0], plane_raw[MPO_PLANE3_SIZE + 1]), (0x22, 0x22));
            assert_eq!((attrs_raw[0], attrs_raw[MPO_ATTRS3_SIZE + 1]), (0x11, 0x11));
            assert_eq!((ptrs_raw[0], ptrs_raw[9]), (0x33, 0x33));
            assert_eq!(teb::last_error(), 0x7403);
        }
    }
}
