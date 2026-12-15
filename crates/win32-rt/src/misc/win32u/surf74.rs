//! Guest-local composition surface validation and frame rate.
//!
//! # Implemented exports
//! - `NtQueryCompositionSurfaceFrameRate(HANDLE, PULONG)` counts bindings and
//!   clears applied by a local FlipManager consumer. This is the Windows 11
//!   rate query layered on the Windows 10 eight-argument token producer.
//! - `win32u!NtValidateCompositionSurfaceHandle(surface: HANDLE, luid: *mut u64) -> NTSTATUS`:
//!   validates a guest `CompositionSurfaceHandle` (created via
//!   `NtCreateCompositionSurfaceHandle` or `dcomp!DCompositionCreateSurfaceHandle`
//!   and optionally duplicated via `NtDCompositionDuplicateHandleToProcess` or
//!   `DuplicateHandle`) for `COMPOSITIONOBJECT_READ` (`0x1`) access and writes
//!   its unique 64-bit `LUID` to `luid` without mutating host state or
//!   `TEB.LastErrorValue`.
//!
//! # Primary factual ABI & behavior evidence (static read-only PE inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `dxgkrnl.sys`
//! (`ImageBase 0x1c0000000`) and `db/wine12_exports.tsv`:
//! - `dxgkrnl.sys!NtCreateCompositionSurfaceHandle` (`0x4a810..0x4a9af`):
//!   allocates a `0xa8`-byte `CompositionSurfaceObject` via `ObCreateObject`,
//!   assigns a unique 64-bit `LUID` via `ZwAllocateLocallyUniqueId` at
//!   `[obj + 0x18]` (`0x4a8bd..0x4a8c1`), initializes `CCompositionSurface` at
//!   `obj + 0x28` (`0x4a9c0..0x4aa45`), and inserts the handle with caller
//!   `desired_access` (`0x4a90f..0x4a914`).
//! - `dxgkrnl.sys!NtValidateCompositionSurfaceHandle` (`0x4c0b0..0x4c1b0`,
//!   SEH scope `0x4c142..0x4c17a -> 0x4c17a`):
//!   - 2 user-mode arguments `(HANDLE hSurface, PLUID pLuid) -> NTSTATUS`; no
//!     DWM process gate.
//!   - Initializes local `luid = 0` (`[rsp + 0x70]`, `0x4c0ca`).
//!   - Calls `ObReferenceObjectByHandle(hSurface, 0x1 (COMPOSITIONOBJECT_READ),
//!     CompositionObjectType, UserMode, &obj, NULL)` (`0x4c0d1..0x4c0ef`), then
//!     verifies composition-object subtype `vtable[0](obj + 0x10) == 1`
//!     (`0x4c106..0x4c118`; mismatch derefs and sets `STATUS_OBJECT_TYPE_MISMATCH`
//!     `0xC0000024` at `0x4c1a6`).
//!   - On handle success, copies the 8-byte `LUID` from `[obj + 0x18]` into
//!     local `luid` (`0x4c129..0x4c12d`) and dereferences `obj`.
//!   - Always executes the output writeout block (`0x4c142..0x4c180`), even
//!     when handle resolution failed:
//!     - `pLuid == NULL` (`0x4c142..0x4c145`) sets status to
//!       `STATUS_INVALID_PARAMETER` (`0xC000000D`, `0x4c16f`), overriding any
//!       handle error.
//!     - Otherwise probes `[pLuid, pLuid + 8)` for write inside SEH
//!       (`0x4c147..0x4c16d`) and writes `luid` (`surface.id` on success, `0` on
//!       handle failure). Any probe/write fault enters SEH handler `0x4c17a` and
//!       returns `STATUS_ACCESS_VIOLATION` (`0xC0000005`), overriding any handle
//!       error.
//!
//! # Audited remaining `Nt*CompositionSurface*` syscalls intentionally left untouched
//! `bind309` implements Bind, UnBind and QueryCompositionSurfaceBinding
//! for guest-local single-resource buffers. The remaining operations were
//! inspected in Windows 11 `10.0.26100.863` `dxgkrnl.sys` and are intentionally
//! omitted because they are DWM-only, depend on unsupported DXGI flip-model
//! composition swapchains (`IDXGIFactory2::CreateSwapChainForComposition`
//! returns `DXGI_ERROR_UNSUPPORTED`) / session `TokenManager` / VAIL, would be
//! failure-only or constant-0 without swapchain fakery, or were removed:
//! - DWM-gated via `DXGGLOBAL` win32k callout `+0x238`
//!   (`UserUnsafeIsCurrentProcessDwm` -> `STATUS_ACCESS_DENIED` `0xC0000022` in
//!   all non-DWM processes), all also requiring bound `CCompositionBuffer` or
//!   `TokenManager` state:
//!   - `NtQueryCompositionSurfaceHDRMetaData` (`0x1de20..0x1e1cd`, gate `0x1def8..0x1df10`)
//!   - `NtQueryCompositionSurfaceRenderingRealization` (`0x1fa50..0x1fcd4`, gate `0x1fa9c..0x1fab2`)
//!   - `NtOpenCompositionSurfaceDirtyRegion` (`0x1f3f0..0x1f7af`, gate `0x1f51d..0x1f530`)
//!   - `NtOpenCompositionSurfaceRealizationInfo` (`0x1e6b0..0x1eab3`, gate `0x1e811..0x1e824`)
//!   - `NtOpenCompositionSurfaceSectionInfo` (`0x97990..0x97bd0`, gate `0x97a6f..0x97a82`;
//!     also returns `STATUS_NOT_IMPLEMENTED` `0xC0000002` at `0x97b2e`)
//!   - `NtSetCompositionSurfaceDirectFlipState` (`0x57470..0x575ab`, gate `0x574b9..0x574cc`)
//!   - `NtSetCompositionSurfaceIndependentFlipInfo` (`0x1e1e0..0x1e4ea`, gate `0x1e34c..0x1e35f`)
//!   - `NtConfirmCompositionSurfaceIndependentFlipEntry` (`0x97810..0x9797e`, gate `0x9789d..0x978b0`)
//! - Non-DWM swapchain / `TokenManager` / VAIL / removed rows:
//!   - `NtNotifyPresentToCompositionSurface` (`0x2f690..0x2fccc`): submits a
//!     `0x430`-byte present token to session `TokenManager` (`vtable+0x68`) on a
//!     bound type-2 swapchain buffer.
//!   - `NtDxgkVailPromoteCompositionSurface` (`0x1f2ab0..0x1f3063`): Hyper-V
//!     VAIL container host-guest promotion (`DXGPROCESS+0x198 & 4`).
//!   - `NtOpenCompositionSurfaceSwapChainHandleInfo`: absent from Windows 11
//!     `26100.863` `dxgkrnl.sys`.

use crate::handles;
use crate::kernel32::memory;
use crate::misc::dcomp;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};

// dxgkrnl 26100.863: CPresentRate::NotifyFrame (24500), query (1f7c0).
// Store the two intervals on the surface object, not its handle or manager.
// A tick wrapping below an interval's start invalidates that interval.
#[derive(Default)]
pub(in crate::misc) struct PresentRate {
    intervals: [(u32, u32); 2],
}

impl PresentRate {
    fn notify(&mut self, now: u32) {
        let mut free = None;
        for (idx, (start, count)) in self.intervals.iter_mut().enumerate() {
            if *start == 0 || now < *start || now - *start > 1000 {
                (*start, *count) = (0, 0);
                free.get_or_insert(idx);
            } else if now - *start <= 500 {
                *count = count.wrapping_add(1);
                return;
            }
        }
        if let Some(idx) = free {
            self.intervals[idx] = (now, 1);
        }
    }

    fn fps(&self, now: u32) -> u32 {
        let mut earliest = now;
        let mut frames = 0u32;
        for (start, count) in self.intervals {
            if start != 0 && now >= start && now - start <= 1000 {
                earliest = earliest.min(start);
                frames = frames.wrapping_add(count);
            }
        }
        frames.wrapping_mul(1000).checked_div(now - earliest).unwrap_or(0)
    }
}

pub(super) fn notify_frame(surface: &dyn handles::KObject) {
    if let Some(s) = surface.as_any().downcast_ref::<dcomp::CompositionSurfaceHandle>() {
        let mut rate = s.rate.lock().unwrap_or_else(|e| e.into_inner());
        rate.notify(unsafe { crate::kernel32::time::GetTickCount() });
    }
}

pub unsafe extern "win64" fn NtQueryCompositionSurfaceFrameRate(
    surface: HANDLE,
    fps: *mut u32,
) -> NTSTATUS {
    if fps.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut value = 0;
    let status = match super::bind309::resolve_surface(surface, dcomp::COMPOSITIONOBJECT_READ) {
        Ok((_, obj)) => {
            let s = obj.as_any().downcast_ref::<dcomp::CompositionSurfaceHandle>().unwrap();
            let rate = s.rate.lock().unwrap_or_else(|e| e.into_inner());
            value = rate.fps(crate::kernel32::time::GetTickCount());
            STATUS_SUCCESS
        }
        Err(status) => status,
    };
    // Retail copies out even on handle errors; a copy fault takes priority.
    if !memory::guest_io_accessible(fps as usize, 4, true)
        || memory::write_guest_io_bytes(fps.cast(), &value.to_le_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    status
}

fn resolve_surface_luid(surface: HANDLE) -> (NTSTATUS, u64) {
    if surface.is_null()
        || surface == handles::CURRENT_PROCESS
        || surface == handles::CURRENT_THREAD
    {
        return (STATUS_INVALID_HANDLE, 0);
    }
    if let Some((id, access)) = dcomp::composition_surface_info(surface) {
        if (access & dcomp::COMPOSITIONOBJECT_READ) == 0 {
            (STATUS_ACCESS_DENIED, 0)
        } else {
            (STATUS_SUCCESS, id)
        }
    } else if handles::get(surface).is_some() {
        (STATUS_OBJECT_TYPE_MISMATCH, 0)
    } else {
        (STATUS_INVALID_HANDLE, 0)
    }
}

/// Validates a guest `CompositionSurfaceHandle` for `COMPOSITIONOBJECT_READ`
/// access and copies its 64-bit `LUID` to `luid`.
pub unsafe extern "win64" fn NtValidateCompositionSurfaceHandle(
    surface: HANDLE,
    luid: *mut u64,
) -> NTSTATUS {
    let (status, surface_luid) = resolve_surface_luid(surface);
    if luid.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(luid as usize, std::mem::size_of::<u64>(), true)
        || memory::write_guest_io_bytes(luid.cast(), &surface_luid.to_le_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::process::{GetCurrentProcess, GetCurrentProcessId};
    use crate::kernel32::threads::{CloseHandle, CreateEventW, DuplicateHandle};
    use crate::misc::win32u::{composition, dconn};
    use crate::teb;
    use crate::types::{FALSE, HRESULT, S_OK};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
    const SENTINEL_LUID: u64 = 0xfeed_face_cafe_babe;

    #[test]
    fn present_rate_uses_inclusive_half_and_full_seconds() {
        let mut rate = PresentRate::default();
        rate.notify(100);
        assert_eq!(rate.fps(100), 0);
        rate.notify(600);
        rate.notify(601);
        assert_eq!(rate.fps(1100), 3);
        assert_eq!(rate.fps(1101), 2);
        assert_eq!(rate.fps(1602), 0);
        rate.notify(u32::MAX - 10);
        assert_eq!(rate.fps(u32::MAX), 100);
        assert_eq!(rate.fps(1), 0);
        rate.notify(1);
        assert_eq!(rate.fps(101), 10);
    }

    #[test]
    fn validate_surface_handle_returns_unique_luids_and_shares_identity_across_aliases() {
        unsafe {
            let pid = GetCurrentProcessId() as i32;
            let cur_proc = GetCurrentProcess();

            let mut h_read: HANDLE = null_mut();
            let mut h_all: HANDLE = null_mut();
            let mut h_dcomp: HANDLE = null_mut();
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_READ,
                    &mut h_read
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    &mut h_all
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                dcomp::DCompositionCreateSurfaceHandle(
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    null(),
                    &mut h_dcomp
                ),
                S_OK
            );
            assert!(!h_read.is_null() && !h_all.is_null() && !h_dcomp.is_null());

            let mut guard = [0xa5u8; 10];
            let out = guard.as_mut_ptr().add(1).cast::<u64>();
            out.write_unaligned(SENTINEL_LUID);

            teb::set_last_error(0x7400_1357);

            assert_eq!(NtValidateCompositionSurfaceHandle(h_read, out), STATUS_SUCCESS);
            let luid_read = out.read_unaligned();
            assert_ne!(luid_read, 0);
            assert_eq!(luid_read, dcomp::composition_surface_info(h_read).unwrap().0);

            assert_eq!(NtValidateCompositionSurfaceHandle(h_all, out), STATUS_SUCCESS);
            let luid_all = out.read_unaligned();
            assert_ne!(luid_all, 0);
            assert_ne!(luid_all, luid_read);
            assert_eq!(luid_all, dcomp::composition_surface_info(h_all).unwrap().0);

            assert_eq!(NtValidateCompositionSurfaceHandle(h_dcomp, out), STATUS_SUCCESS);
            let luid_dcomp = out.read_unaligned();
            assert_ne!(luid_dcomp, 0);
            assert_ne!(luid_dcomp, luid_read);
            assert_ne!(luid_dcomp, luid_all);
            assert_eq!(luid_dcomp, dcomp::composition_surface_info(h_dcomp).unwrap().0);
            assert_eq!((guard[0], guard[9]), (0xa5, 0xa5));
            assert_eq!(teb::last_error(), 0x7400_1357);

            // Aliases created via NtDCompositionDuplicateHandleToProcess and DuplicateHandle
            // validate to the exact same surface LUID and outlive closing the original handle.
            let mut alias_dcomp: HANDLE = null_mut();
            let mut alias_win32: HANDLE = null_mut();
            assert_eq!(
                composition::NtDCompositionDuplicateHandleToProcess(h_all, pid, &mut alias_dcomp),
                STATUS_SUCCESS
            );
            assert_ne!(
                DuplicateHandle(
                    cur_proc,
                    h_all,
                    cur_proc,
                    &mut alias_win32,
                    0,
                    FALSE,
                    DUPLICATE_SAME_ACCESS
                ),
                0
            );
            assert_ne!(alias_dcomp, h_all);
            assert_ne!(alias_win32, h_all);
            assert_ne!(alias_dcomp, alias_win32);

            teb::set_last_error(0x7400_1358);
            assert_eq!(NtValidateCompositionSurfaceHandle(alias_dcomp, out), STATUS_SUCCESS);
            assert_eq!(out.read_unaligned(), luid_all);
            assert_eq!(NtValidateCompositionSurfaceHandle(alias_win32, out), STATUS_SUCCESS);
            assert_eq!(out.read_unaligned(), luid_all);
            assert_eq!(teb::last_error(), 0x7400_1358);

            // Interoperate with IDCompositionDevice::CreateSurfaceFromHandle (vtable slot 10).
            let mut dev: *mut c_void = null_mut();
            assert_eq!(
                dcomp::DCompositionCreateDevice(
                    null_mut(),
                    &dcomp::IID_IDCompositionDevice,
                    &mut dev
                ),
                S_OK
            );
            let dev_vtbl = *(dev as *const *const usize);
            let dev_release: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute_copy(&*dev_vtbl.add(2));
            let create_from_handle: unsafe extern "win64" fn(
                *mut c_void,
                HANDLE,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute_copy(&*dev_vtbl.add(10));
            let mut com_surf: *mut c_void = null_mut();
            assert_eq!(create_from_handle(dev, alias_dcomp, &mut com_surf), S_OK);
            assert!(!com_surf.is_null());
            let surf_vtbl = *(com_surf as *const *const usize);
            let surf_release: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute_copy(&*surf_vtbl.add(2));
            surf_release(com_surf);
            dev_release(dev);

            // Closing the original handle invalidates only that handle; aliases keep working.
            assert_ne!(CloseHandle(h_all), 0);
            teb::set_last_error(0x7400_1359);
            out.write_unaligned(SENTINEL_LUID);
            assert_eq!(
                NtValidateCompositionSurfaceHandle(h_all, out),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(NtValidateCompositionSurfaceHandle(alias_dcomp, out), STATUS_SUCCESS);
            assert_eq!(out.read_unaligned(), luid_all);
            assert_eq!(NtValidateCompositionSurfaceHandle(alias_win32, out), STATUS_SUCCESS);
            assert_eq!(out.read_unaligned(), luid_all);

            assert_eq!((guard[0], guard[9]), (0xa5, 0xa5));
            assert_eq!(teb::last_error(), 0x7400_1359);

            assert_ne!(CloseHandle(alias_dcomp), 0);
            assert_ne!(CloseHandle(alias_win32), 0);
            assert_ne!(CloseHandle(h_read), 0);
            assert_ne!(CloseHandle(h_dcomp), 0);
        }
    }

    #[test]
    fn validate_surface_handle_enforces_access_type_null_and_fault_precedence() {
        unsafe {
            let mut h_valid: HANDLE = null_mut();
            let mut h_write_nt: HANDLE = null_mut();
            let mut h_write_dcomp: HANDLE = null_mut();
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    &mut h_valid
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_WRITE,
                    &mut h_write_nt
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                dcomp::DCompositionCreateSurfaceHandle(
                    dcomp::COMPOSITIONOBJECT_WRITE,
                    null(),
                    &mut h_write_dcomp
                ),
                S_OK
            );

            let event = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!event.is_null());
            let mut sync_obj: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateSynchronizationObject(&mut sync_obj),
                STATUS_SUCCESS
            );

            let mut guard = [0x5au8; 10];
            let out = guard.as_mut_ptr().add(1).cast::<u64>();

            teb::set_last_error(0x7400_2468);

            // Write-only surface handles lack COMPOSITIONOBJECT_READ -> STATUS_ACCESS_DENIED + zeroed output.
            for h in [h_write_nt, h_write_dcomp] {
                out.write_unaligned(SENTINEL_LUID);
                assert_eq!(
                    NtValidateCompositionSurfaceHandle(h, out),
                    STATUS_ACCESS_DENIED
                );
                assert_eq!(out.read_unaligned(), 0);
            }

            // Foreign kernel objects -> STATUS_OBJECT_TYPE_MISMATCH + zeroed output.
            for foreign in [event, sync_obj] {
                out.write_unaligned(SENTINEL_LUID);
                assert_eq!(
                    NtValidateCompositionSurfaceHandle(foreign, out),
                    STATUS_OBJECT_TYPE_MISMATCH
                );
                assert_eq!(out.read_unaligned(), 0);
            }

            // Null, pseudo, and bogus handles -> STATUS_INVALID_HANDLE + zeroed output.
            for invalid in [
                null_mut(),
                handles::CURRENT_PROCESS,
                handles::CURRENT_THREAD,
                0x7777_6660usize as HANDLE,
            ] {
                out.write_unaligned(SENTINEL_LUID);
                assert_eq!(
                    NtValidateCompositionSurfaceHandle(invalid, out),
                    STATUS_INVALID_HANDLE
                );
                assert_eq!(out.read_unaligned(), 0);
            }
            assert_eq!((guard[0], guard[9]), (0x5a, 0x5a));

            // Null output pointer overrides handle status with STATUS_INVALID_PARAMETER.
            for h in [h_valid, h_write_nt, event, null_mut()] {
                assert_eq!(
                    NtValidateCompositionSurfaceHandle(h, null_mut()),
                    STATUS_INVALID_PARAMETER
                );
            }

            // Unwritable output pointers override handle status with STATUS_ACCESS_VIOLATION.
            for bad_ptr in [0x10usize as *mut u64, (usize::MAX - 3) as *mut u64] {
                assert_eq!(
                    NtValidateCompositionSurfaceHandle(h_valid, bad_ptr),
                    STATUS_ACCESS_VIOLATION
                );
                assert_eq!(
                    NtValidateCompositionSurfaceHandle(null_mut(), bad_ptr),
                    STATUS_ACCESS_VIOLATION
                );
            }
            assert_eq!(teb::last_error(), 0x7400_2468);

            // Real read-only and no-access guest pages plus cross-page RW->RO straddle.
            let pages = memory::VirtualAlloc(
                null_mut(),
                0x8000,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let ro_page = pages.add(0x4000); // separate host page on ARM64
            ro_page.cast::<u64>().write_unaligned(SENTINEL_LUID);
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(
                    ro_page.cast(),
                    0x1000,
                    memory::PAGE_READONLY,
                    &mut old_prot
                ),
                0
            );
            teb::set_last_error(0x7400_2469);
            assert_eq!(
                NtValidateCompositionSurfaceHandle(h_valid, ro_page.cast::<u64>()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtValidateCompositionSurfaceHandle(null_mut(), ro_page.cast::<u64>()),
                STATUS_ACCESS_VIOLATION
            );
            let straddle = ro_page.sub(4).cast::<u64>();
            straddle.cast::<u32>().write_unaligned(0x1122_3344);
            assert_eq!(
                NtValidateCompositionSurfaceHandle(h_valid, straddle),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(straddle.cast::<u32>().read_unaligned(), 0x1122_3344);
            assert_eq!(ro_page.cast::<u64>().read_unaligned(), SENTINEL_LUID);
            assert_eq!(teb::last_error(), 0x7400_2469);

            assert_ne!(
                memory::VirtualProtect(
                    ro_page.cast(),
                    0x1000,
                    memory::PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            teb::set_last_error(0x7400_246a);
            assert_eq!(
                NtValidateCompositionSurfaceHandle(h_valid, ro_page.cast::<u64>()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(teb::last_error(), 0x7400_246a);

            assert_ne!(memory::VirtualFree(pages.cast(), 0, memory::MEM_RELEASE), 0);
            assert_ne!(CloseHandle(sync_obj), 0);
            assert_ne!(CloseHandle(event), 0);
            assert_ne!(CloseHandle(h_write_dcomp), 0);
            assert_ne!(CloseHandle(h_write_nt), 0);
            assert_ne!(CloseHandle(h_valid), 0);
        }
    }
}
