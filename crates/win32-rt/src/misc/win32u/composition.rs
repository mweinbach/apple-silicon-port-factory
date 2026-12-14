//! DirectComposition services shared with the runtime's local DComp and DWM.
//!
//! Wine 12.0-rc2 dlls/win32u/win32u.spec names these calls without types.
//! Native declarations follow System Informer's phnt/include/ntuser.h.
//! Access bits and wait behavior follow the Windows SDK dcomp.h and the
//! Microsoft Learn "Compositor clock" multiple-event example.

use crate::handles;
use crate::kernel32::{memory, process, time};
use crate::misc::{dcomp, dwmapi};
use crate::ntdll::{
    NtDelayExecution, NtWaitForMultipleObjects, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, STATUS_TIMEOUT, STATUS_UNSUCCESSFUL,
};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, HANDLE, NTSTATUS, S_OK};

const STATUS_GRAPHICS_PRESENT_OCCLUDED: NTSTATUS = 0xc01e_0006u32 as i32;

fn writable(out: *mut HANDLE) -> bool {
    memory::guest_io_accessible(out as usize, std::mem::size_of::<HANDLE>(), true)
}

// A handle becomes the caller's responsibility only after successful copyout.
unsafe fn publish(handle: HANDLE, out: *mut HANDLE) -> NTSTATUS {
    if memory::write_guest_io_bytes(out.cast(), &(handle as usize).to_le_bytes()).is_err() {
        handles::close(handle);
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtCreateCompositionSurfaceHandle(
    reserved: isize,
    desired_access: u32,
    surface: *mut HANDLE,
) -> NTSTATUS {
    if reserved != 0 || desired_access & !dcomp::COMPOSITIONOBJECT_ALL_ACCESS != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    // The SDK reserves the zero-access case for cross-process duplication.
    // This provider has no external-process composition service.
    if desired_access == 0 {
        return STATUS_NOT_SUPPORTED;
    }
    if !writable(surface) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut handle = std::ptr::null_mut();
    match dcomp::DCompositionCreateSurfaceHandle(desired_access, std::ptr::null(), &mut handle) {
        S_OK if !handle.is_null() => publish(handle, surface),
        E_INVALIDARG => STATUS_INVALID_PARAMETER,
        E_OUTOFMEMORY => STATUS_NO_MEMORY,
        _ => STATUS_UNSUCCESSFUL,
    }
}

pub unsafe extern "win64" fn NtDCompositionDuplicateHandleToProcess(
    resource: HANDLE,
    process_id: i32,
    target: *mut HANDLE,
) -> NTSTATUS {
    if process_id as u32 != process::GetCurrentProcessId() {
        return STATUS_ACCESS_DENIED;
    }
    if !writable(target) {
        return STATUS_ACCESS_VIOLATION;
    }
    // Retain and validate the exact object before making another handle.
    // Looking up the caller's number again could race close and reuse.
    let Some(surface) = handles::get_as::<dcomp::CompositionSurfaceHandle>(resource) else {
        return if handles::get(resource).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
    };
    publish(handles::insert(surface), target)
}

// DWM samples the phase in 100 ns interrupt time. Keep that precision all
// the way into the NT wait even when the next refresh is less than 1 ms
// away. If DWM sampled just before a boundary, that boundary is already due.
fn deadline(ticks: u64, timeout_ms: u32, count: u32) -> (i64, NTSTATUS) {
    let limit = u64::from(timeout_ms) * 10_000;
    if timeout_ms == 0 || (timeout_ms != u32::MAX && limit < ticks) {
        (-(limit as i64), STATUS_TIMEOUT)
    } else {
        (-(ticks as i64), count as NTSTATUS)
    }
}

pub unsafe extern "win64" fn NtDCompositionWaitForCompositorClock(
    count: u32,
    objects: *const HANDLE,
    timeout_ms: u32,
) -> NTSTATUS {
    // Reserve one of MAXIMUM_WAIT_OBJECTS for the clock.
    if count >= 64 || (count != 0 && objects.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some((last, period)) = dwmapi::composition_clock() else {
        return STATUS_GRAPHICS_PRESENT_OCCLUDED;
    };
    let _scheduling = dwmapi::enter_mmcss_override();
    let until_tick = last
        .saturating_add(period)
        .saturating_sub(time::interrupt_time_100ns());
    let (relative, elapsed_result) = deadline(until_tick, timeout_ms, count);
    if count == 0 {
        if relative != 0 {
            let status = NtDelayExecution(0, &relative);
            if status != STATUS_SUCCESS {
                return status;
            }
        }
    } else {
        // WaitAny snapshots unaligned handles, checks access, consumes
        // auto-reset events once, and returns the winning object's index.
        let status = NtWaitForMultipleObjects(count, objects, 1, 0, &relative);
        if status != STATUS_TIMEOUT {
            return status;
        }
    }
    // The clock has index count in a successful wait. A refresh boundary
    // establishes a pacing tick only, never a GPU presentation or frame ID.
    elapsed_result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CreateEventW, SetEvent};
    use crate::teb;
    use std::ptr::{null, null_mut};

    #[test]
    fn native_surface_and_duplicate_share_dcomp_identity_and_access() {
        unsafe {
            let pid = process::GetCurrentProcessId() as i32;
            for access in 1..=3 {
                let mut guard = [0xcdu8; 10];
                let out = guard.as_mut_ptr().add(1).cast::<HANDLE>();
                teb::set_last_error(0x5678);
                assert_eq!(
                    NtCreateCompositionSurfaceHandle(0, access, out),
                    STATUS_SUCCESS
                );
                let original = out.read_unaligned();
                let info = dcomp::composition_surface_info(original).unwrap();
                assert_eq!(info.1, access);
                assert_eq!(
                    NtDCompositionDuplicateHandleToProcess(original, pid, out),
                    STATUS_SUCCESS
                );
                let alias = out.read_unaligned();
                assert_ne!(original, alias);
                assert_eq!((guard[0], guard[9]), (0xcd, 0xcd));
                assert!(handles::close(original));
                assert_eq!(dcomp::composition_surface_info(alias), Some(info));
                assert_eq!(teb::last_error(), 0x5678);
                assert!(handles::close(alias));
            }
        }
    }

    #[test]
    fn surface_failures_leave_outputs_and_foreign_objects_alone() {
        unsafe {
            let pid = process::GetCurrentProcessId() as i32;
            let sentinel = 0x1234usize as HANDLE;
            let mut out = sentinel;
            assert_eq!(
                NtCreateCompositionSurfaceHandle(1isize << 40, 3, &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtCreateCompositionSurfaceHandle(0, 4, &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtCreateCompositionSurfaceHandle(0, 0, &mut out),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtCreateCompositionSurfaceHandle(0, 3, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            let event = CreateEventW(null_mut(), 0, 1, null());
            assert!(!event.is_null());
            assert_eq!(
                NtDCompositionDuplicateHandleToProcess(event, pid, &mut out),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtDCompositionDuplicateHandleToProcess(null_mut(), pid, &mut out),
                STATUS_INVALID_HANDLE
            );
            assert!(handles::close(event));
            let mut surface = null_mut();
            assert_eq!(
                dcomp::DCompositionCreateSurfaceHandle(3, null(), &mut surface),
                S_OK
            );
            assert_eq!(
                NtDCompositionDuplicateHandleToProcess(surface, pid ^ 1, &mut out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionDuplicateHandleToProcess(surface, pid, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(out, sentinel);
            assert!(handles::close(surface));
        }
    }

    #[test]
    fn pacing_uses_submillisecond_ticks_and_distinguishes_timeout() {
        assert_eq!(deadline(5_001, 1, 2), (-5_001, 2));
        assert_eq!(deadline(10_000, 1, 3), (-10_000, 3));
        assert_eq!(deadline(10_001, 1, 3), (-10_000, STATUS_TIMEOUT));
        assert_eq!(deadline(0, 0, 0), (0, STATUS_TIMEOUT));
        assert_eq!(deadline(0, u32::MAX, 1), (0, 1));
    }

    #[test]
    fn compositor_wait_returns_first_event_or_clock_and_consumes_auto_reset_once() {
        unsafe {
            let a = CreateEventW(null_mut(), 0, 0, null());
            let b = CreateEventW(null_mut(), 0, 1, null());
            assert!(!a.is_null() && !b.is_null());
            let mut guard = [0xcfu8; 18];
            let objects = guard.as_mut_ptr().add(1).cast::<HANDLE>();
            objects.write_unaligned(a);
            objects.add(1).write_unaligned(b);
            teb::set_last_error(0x1357);
            assert_eq!(NtDCompositionWaitForCompositorClock(2, objects, 0), 1);
            assert_eq!(
                NtDCompositionWaitForCompositorClock(2, objects, 0),
                STATUS_TIMEOUT
            );
            assert_ne!(SetEvent(a), 0);
            assert_eq!(
                NtDCompositionWaitForCompositorClock(2, objects, u32::MAX),
                0
            );
            assert_eq!(
                NtDCompositionWaitForCompositorClock(2, objects, u32::MAX),
                2
            );
            assert_eq!(
                NtDCompositionWaitForCompositorClock(0, null(), 0),
                STATUS_TIMEOUT
            );
            assert_eq!(
                NtDCompositionWaitForCompositorClock(0, null(), u32::MAX),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionWaitForCompositorClock(64, objects, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionWaitForCompositorClock(1, null(), 0),
                STATUS_INVALID_PARAMETER
            );
            objects.write_unaligned(null_mut());
            assert_eq!(
                NtDCompositionWaitForCompositorClock(1, objects, 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(teb::last_error(), 0x1357);
            assert_eq!((guard[0], guard[17]), (0xcf, 0xcf));
            assert!(handles::close(a) && handles::close(b));
        }
    }
}
