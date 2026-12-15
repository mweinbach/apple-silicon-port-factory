//! Synchronous, process-local channel commits. Win64 DComp call sites:
//! 0x26292..0x262d8 initializes a DWORD and a single byte, then passes their
//! addresses, a zero-extended byte and a synchronization handle. 0x23e83 and
//! 0x24c64 query selector 2 into a DWORD. 0x1c5e0 tests a byte after release.
//! Raw channels have no presentation target, so these commits do not publish frames.

use super::{composition, dconn};
use crate::handles;
use crate::kernel32::memory;
use crate::ntdll::{
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};

pub unsafe extern "win64" fn NtDCompositionGetBatchId(
    channel: u32,
    selector: u32,
    out: *mut u32,
) -> NTSTATUS {
    if out.is_null() { return STATUS_INVALID_PARAMETER; }
    if dconn::is_dwm_channel(channel) { return STATUS_INVALID_PARAMETER; }
    let Some(batch) = composition::channel_batch_id(channel) else {
        return STATUS_INVALID_HANDLE;
    };
    if selector != 2 {
        return crate::ntdll::STATUS_NOT_SUPPORTED;
    }
    match memory::write_guest_io_bytes(out.cast(), &batch.to_le_bytes()) {
        Ok(()) => STATUS_SUCCESS,
        Err(_) => STATUS_ACCESS_VIOLATION,
    }
}

pub unsafe extern "win64" fn NtDCompositionReleaseAllResources(
    channel: u32,
    pending: *mut u8,
) -> NTSTATUS {
    if dconn::is_dwm_channel(channel) {
        return STATUS_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(pending as usize, 1, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let has_deleted = match composition::release_channel_resources(channel) {
        Ok(has_deleted) => has_deleted,
        Err(status) => return status,
    };
    match memory::write_guest_io_bytes(pending, &[u8::from(has_deleted)]) {
        Ok(()) => STATUS_SUCCESS,
        Err(_) => STATUS_ACCESS_VIOLATION,
    }
}

/// Commits a guest-local DirectComposition channel batch.
///
/// Validates the live channel handle from `NtDCompositionCreateChannel`,
/// checks the optional batch ID and required sync byte before mutating state.
/// An uncommitted `sync_object` defers app completion until explicit
/// `NtDCompositionCommitSynchronizationObject` without marking `sync_object`
/// committed; an already-committed `sync_object` is ignored and commits
/// unsynchronized. Advances the per-channel monotonic non-zero batch ID and
/// writes optional outputs using checked unaligned guest I/O without mutating
/// caller `LastError`.
pub unsafe extern "win64" fn NtDCompositionCommitChannel(
    channel: HANDLE,
    out_batch_id: *mut u32,
    out_in_sync: *mut u8,
    _in_sync: u8,
    sync_object: HANDLE,
) -> NTSTATUS {
    // win32kbase 17763.802, 39f3e..39f47 and c7243: only the DWORD is optional.
    if out_in_sync.is_null() { return STATUS_INVALID_PARAMETER; }
    let raw_channel = channel as usize;
    if raw_channel == 0 || raw_channel > u32::MAX as usize {
        return STATUS_INVALID_HANDLE;
    }
    let cid = raw_channel as u32;
    if dconn::is_dwm_channel(cid) { return STATUS_INVALID_PARAMETER; }
    if composition::channel_batch_id(cid).is_none() {
        return STATUS_INVALID_HANDLE;
    }

    if !out_batch_id.is_null()
        && !memory::guest_io_accessible(out_batch_id as usize, std::mem::size_of::<u32>(), true)
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if !memory::guest_io_accessible(out_in_sync as usize, 1, true)
    {
        return STATUS_ACCESS_VIOLATION;
    }

    // CApplicationChannel::CommitChannel (26100 62120, 19041 4eda0)
    // ignores failed optional sync resolution and already committed groups.
    let sync_obj = handles::get_as::<dconn::DCompSyncObject>(sync_object)
        .filter(|obj| !obj.committed());

    if !out_batch_id.is_null()
        && (out_in_sync as usize).wrapping_sub(out_batch_id as usize) < 4
    {
        return STATUS_INVALID_PARAMETER;
    }
    use crate::kernel32::guest::OutputBatch;
    let flag = (out_in_sync as usize, 1);
    let (single, pair) = if out_batch_id.is_null() {
        (OutputBatch::capture([flag]), None)
    } else {
        (None, OutputBatch::capture([(out_batch_id as usize, 4), flag]))
    };
    if single.is_none() && pair.is_none() {
        return STATUS_ACCESS_VIOLATION;
    }
    match composition::commit_channel(cid, sync_obj, |id| {
        single.is_some_and(|out| out.publish([&[0]]))
            || pair.is_some_and(|out| out.publish([&id.to_le_bytes(), &[0]]))
    }) {
        Ok(_) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, WaitForSingleObject};
    use crate::teb;
    use crate::types::{TRUE, FALSE};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x102;

    #[test]
    fn commit_channel_validation_and_negative_paths_preserve_outputs_and_state() {
        unsafe {
            let mut ch: HANDLE = null_mut();
            let mut ch_sz: usize = 0x1000;
            let mut ch_map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch, &mut ch_sz, &mut ch_map),
                STATUS_SUCCESS
            );
            let cid = ch as usize as u32;

            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(
                dconn::NtDCompositionSetChannelCommitCompletionEvent(cid, ev, 0),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            let mut batch_guard = [0xaau8; 6];
            let mut sync_guard = [0xbbu8; 6];
            let out_batch = batch_guard.as_mut_ptr().add(1).cast::<u32>();
            let out_sync = sync_guard.as_mut_ptr().add(1).cast::<u8>();
            out_batch.write_unaligned(0xdead_c0de);
            out_sync.write_unaligned(0x55);

            teb::set_last_error(0x7052_0001);

            // Invalid channel handles are rejected without touching outputs or armed event.
            assert_eq!(
                NtDCompositionCommitChannel(null_mut(), out_batch, out_sync, 0, null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionCommitChannel(
                    ((1usize << 32) | (cid as usize)) as HANDLE,
                    out_batch,
                    out_sync,
                    0,
                    null_mut()
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionCommitChannel(
                    (cid ^ 0x7fff) as usize as HANDLE,
                    out_batch,
                    out_sync,
                    0,
                    null_mut()
                ),
                STATUS_INVALID_HANDLE
            );

            // Unwritable non-null output pointers fail before signaling armed event.
            assert_eq!(
                NtDCompositionCommitChannel(
                    ch,
                    0x10usize as *mut u32,
                    out_sync,
                    0,
                    null_mut()
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionCommitChannel(
                    ch,
                    out_batch,
                    0x10usize as *mut u8,
                    0,
                    null_mut()
                ),
                STATUS_ACCESS_VIOLATION
            );

            assert_eq!(NtDCompositionCommitChannel(ch, out_batch, out_batch.cast(), 0, ev),
                STATUS_INVALID_PARAMETER);
            assert_eq!(out_batch.read_unaligned(), 0xdead_c0de);
            assert_eq!(out_sync.read_unaligned(), 0x55);
            assert_eq!((batch_guard[0], batch_guard[5]), (0xaa, 0xaa));
            assert_eq!((sync_guard[0], sync_guard[2]), (0xbb, 0xbb));
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            assert_eq!(teb::last_error(), 0x7052_0001);

            // Already-committed sync object is ignored and commits unsynchronized.
            let mut committed_sync: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateSynchronizationObject(&mut committed_sync),
                STATUS_SUCCESS
            );
            assert_eq!(
                dconn::NtDCompositionCommitSynchronizationObject(committed_sync),
                STATUS_SUCCESS
            );
            assert_ne!(ResetEvent(ev), 0);
            assert_eq!(
                NtDCompositionCommitChannel(ch, out_batch, out_sync, 1, committed_sync),
                STATUS_SUCCESS
            );
            assert_eq!(out_batch.read_unaligned(), 1);
            assert_eq!(out_sync.read_unaligned(), 0);
            assert_eq!((batch_guard[0], batch_guard[5]), (0xaa, 0xaa));
            assert_eq!((sync_guard[0], sync_guard[2]), (0xbb, 0xbb));
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(teb::last_error(), 0x7052_0001);

            for (index, invalid) in [0x7777_6660usize as HANDLE, ev].into_iter().enumerate() {
                assert_ne!(ResetEvent(ev), 0);
                assert_eq!(NtDCompositionCommitChannel(ch, out_batch, out_sync, 0, invalid), 0);
                assert_eq!(out_batch.read_unaligned(), index as u32 + 2);
                assert_eq!(out_sync.read_unaligned(), 0);
                assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            }
            assert_eq!(composition::NtDCompositionDestroyChannel(ch), STATUS_SUCCESS);
            assert_ne!(CloseHandle(committed_sync), 0);
            assert_ne!(CloseHandle(ev), 0);
        }
    }

    #[test]
    fn commit_channel_advances_batches_signals_events_and_wakes_sync_waiters() {
        unsafe {
            let mut ch1: HANDLE = null_mut();
            let mut sz1: usize = 0x1000;
            let mut map1: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch1, &mut sz1, &mut map1),
                STATUS_SUCCESS
            );
            let cid1 = ch1 as usize as u32;

            let mut ch2: HANDLE = null_mut();
            let mut sz2: usize = 0x1000;
            let mut map2: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch2, &mut sz2, &mut map2),
                STATUS_SUCCESS
            );
            let cid2 = ch2 as usize as u32;
            assert_ne!(cid1, cid2);

            let ch_ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            let conn_ev = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!ch_ev.is_null() && !conn_ev.is_null());

            assert_eq!(
                dconn::NtDCompositionSetChannelCommitCompletionEvent(cid1, ch_ev, 0),
                STATUS_SUCCESS
            );

            let mut conn: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateConnection(TRUE, conn_ev, &mut conn),
                STATUS_SUCCESS
            );

            let mut batch_guard = [0xccu8; 6];
            let mut sync_guard = [0xddu8; 6];
            let out_batch = batch_guard.as_mut_ptr().add(1).cast::<u32>();
            let out_sync = sync_guard.as_mut_ptr().add(1).cast::<u8>();
            out_batch.write_unaligned(0);
            out_sync.write_unaligned(1);

            teb::set_last_error(0x7052_0002);

            // Commit without sync object signals armed channel completion event and writes odd-aligned outputs.
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_TIMEOUT);
            assert_eq!(
                NtDCompositionCommitChannel(ch1, out_batch, out_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            let b1 = out_batch.read_unaligned();
            assert_eq!(b1, 1);
            let mut queried = 0;
            assert_eq!(NtDCompositionGetBatchId(cid1, 2, &mut queried), STATUS_SUCCESS);
            assert_eq!(queried, b1);
            assert_eq!(NtDCompositionGetBatchId(cid1, 2, null_mut()), STATUS_INVALID_PARAMETER);
            let mut section = null_mut();
            assert_eq!(dconn::NtDCompositionCreateAndBindSharedSection(cid1, 1, 4096, &mut section), STATUS_SUCCESS);
            assert_eq!(NtDCompositionReleaseAllResources(cid1, null_mut()), STATUS_ACCESS_VIOLATION);
            assert_eq!(composition::check_channel_resource_slot(cid1, 1), Err(STATUS_INVALID_PARAMETER));
            let mut pending = [0xa5; 2];
            assert_eq!(NtDCompositionReleaseAllResources(cid1, pending.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(pending, [0, 0xa5]);
            assert_eq!(composition::check_channel_resource_slot(cid1, 1), Ok(()));
            assert_ne!(CloseHandle(section), 0);
            assert_eq!(out_sync.read_unaligned(), 0);
            assert_eq!((batch_guard[0], batch_guard[5]), (0xcc, 0xcc));
            assert_eq!((sync_guard[0], sync_guard[2]), (0xdd, 0xdd));
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);
            assert_ne!(ResetEvent(ch_ev), 0);

            assert_eq!(
                NtDCompositionCommitChannel(ch1, null_mut(), null_mut(), 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_TIMEOUT);
            assert_eq!(
                NtDCompositionCommitChannel(ch1, null_mut(), out_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_OBJECT_0);
            assert_ne!(ResetEvent(ch_ev), 0);

            // Second channel maintains independent batch ID sequence starting at 1.
            let mut ch2_batch: u32 = 0;
            let mut ch2_sync: u8 = 1;
            assert_eq!(
                NtDCompositionCommitChannel(ch2, &mut ch2_batch, &mut ch2_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(ch2_batch, 1);
            assert_eq!(ch2_sync, 0);
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_TIMEOUT);
            assert_ne!(ResetEvent(ch_ev), 0);

            // Commit with uncommitted DCompSyncObject defers completion until explicit sync commit.
            let mut sync_h: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateSynchronizationObject(&mut sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_TIMEOUT);

            let sync_addr = sync_h as usize;
            let waiter =
                std::thread::spawn(move || WaitForSingleObject(sync_addr as HANDLE, 5_000));

            out_sync.write_unaligned(1);
            assert_eq!(
                NtDCompositionCommitChannel(ch1, out_batch, out_sync, 1, sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(out_batch.read_unaligned(), 3);
            assert_eq!(out_sync.read_unaligned(), 0);
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_TIMEOUT);
            assert!(!waiter.is_finished());

            // Explicit sync commit wakes the waiter and releases deferred ch1 completion.
            assert_eq!(
                dconn::NtDCompositionCommitSynchronizationObject(sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(waiter.join().unwrap(), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_OBJECT_0);
            assert_eq!(
                composition::NtDCompositionWaitForCompositorClock(1, &sync_h, 0),
                0
            );
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_OBJECT_0);

            // Repeat explicit commit is idempotent without re-signaling conn_ev.
            assert_eq!(
                dconn::NtDCompositionCommitSynchronizationObject(sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);

            // Re-submitting an already-committed sync object ignores it and commits unsynchronized.
            assert_ne!(ResetEvent(ch_ev), 0);
            assert_eq!(
                NtDCompositionCommitChannel(ch1, out_batch, out_sync, 1, sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(out_batch.read_unaligned(), 4);
            assert_eq!(out_sync.read_unaligned(), 0);
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);

            // Next valid commit on ch1 sees batch ID 5.
            assert_eq!(
                NtDCompositionCommitChannel(ch1, out_batch, out_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(out_batch.read_unaligned(), 5);

            // Destroying ch1 invalidates future commits on ch1 while ch2 remains operational.
            assert_eq!(
                composition::NtDCompositionDestroyChannel(ch1),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionCommitChannel(ch1, out_batch, out_sync, 0, null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionCommitChannel(ch2, &mut ch2_batch, &mut ch2_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(ch2_batch, 2);
            assert_eq!(teb::last_error(), 0x7052_0002);

            assert_eq!(
                composition::NtDCompositionDestroyChannel(ch2),
                STATUS_SUCCESS
            );
            assert_eq!(dconn::NtDCompositionDestroyConnection(conn), STATUS_SUCCESS);
            assert_ne!(CloseHandle(sync_h), 0);
            assert_ne!(CloseHandle(ch_ev), 0);
            assert_ne!(CloseHandle(conn_ev), 0);
        }
    }

    #[test]
    fn app_commit_does_not_prematurely_release_dwm_sync_group() {
        unsafe {
            let conn_ev = CreateEventW(null_mut(), FALSE, FALSE, null());
            let ch_ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!conn_ev.is_null() && !ch_ev.is_null());

            let mut conn: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateConnection(TRUE, conn_ev, &mut conn),
                STATUS_SUCCESS
            );
            let mut dwm_ch: u32 = 0;
            assert_eq!(dconn::NtDCompositionCreateDwmChannel(&mut dwm_ch), STATUS_SUCCESS);

            let (mut app_ch, mut sz, mut map) = (null_mut(), 0x1000usize, null_mut());
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut app_ch, &mut sz, &mut map),
                STATUS_SUCCESS
            );
            let app_cid = app_ch as usize as u32;
            assert_eq!(
                dconn::NtDCompositionSetChannelCommitCompletionEvent(app_cid, ch_ev, 0),
                STATUS_SUCCESS
            );

            let mut sync_h: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateSynchronizationObject(&mut sync_h),
                STATUS_SUCCESS
            );

            // Submit DWM batch and app channel commit on the same uncommitted sync object.
            assert_eq!(dconn::NtDCompositionSubmitDWMBatch(dwm_ch, 0x4242, sync_h), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_OBJECT_0);
            let (mut app_batch, mut out_sync) = (0u32, 1u8);
            assert_eq!(
                NtDCompositionCommitChannel(app_ch, &mut app_batch, &mut out_sync, 1, sync_h),
                STATUS_SUCCESS
            );
            assert_eq!((app_batch, out_sync), (1, 0));
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);

            // Explicit frame drain sees no DWM batch yet because sync is still uncommitted.
            let mut clock = [0u8; 0x88];
            clock[16..24].copy_from_slice(&120_000u64.to_le_bytes());
            for (dst, value) in clock[0x70..0x84]
                .chunks_mut(4)
                .zip(crate::misc::dcomp::frames::INITIAL_CAPS)
            {
                dst.copy_from_slice(&value.to_le_bytes());
            }
            let mut frame1 = 0u64;
            assert_eq!(
                dconn::NtDCompositionBeginFrame(conn, clock.as_ptr(), &mut frame1),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_OBJECT_0);
            let mut head: *const u8 = 1usize as *const u8;
            assert_eq!(
                dconn::NtDCompositionGetConnectionBatch(conn, &frame1, &mut head),
                STATUS_SUCCESS
            );
            assert!(head.is_null());
            let confirm1 = [frame1, 0, 120_000, 120_000, 0, 0];
            assert_eq!(
                dconn::NtDCompositionConfirmFrame(conn, confirm1.as_ptr().cast()),
                STATUS_SUCCESS
            );

            // Explicit sync commit releases app completion and unblocks the DWM sync group.
            assert_eq!(
                dconn::NtDCompositionCommitSynchronizationObject(sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);

            assert_eq!(composition::NtDCompositionDestroyChannel(app_ch), STATUS_SUCCESS);

            let mut frame2 = 0u64;
            assert_eq!(
                dconn::NtDCompositionBeginFrame(conn, clock.as_ptr(), &mut frame2),
                STATUS_SUCCESS
            );
            head = null();
            assert_eq!(
                dconn::NtDCompositionGetConnectionBatch(conn, &frame2, &mut head),
                STATUS_SUCCESS
            );
            assert!(!head.is_null());
            let confirm2 = [frame2, 0, 120_000, 120_000, 0, 0];
            assert_eq!(
                dconn::NtDCompositionConfirmFrame(conn, confirm2.as_ptr().cast()),
                STATUS_SUCCESS
            );

            assert_eq!(dconn::NtDCompositionDestroyConnection(conn), STATUS_SUCCESS);
            assert_ne!(CloseHandle(sync_h), 0);
            assert_ne!(CloseHandle(ch_ev), 0);
            assert_ne!(CloseHandle(conn_ev), 0);
        }
    }
}
