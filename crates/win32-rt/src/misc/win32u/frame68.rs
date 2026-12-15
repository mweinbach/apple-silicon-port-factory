//! DirectComposition channel batch confirmation in the guest compositor.
//!
//! # Primary ABI & behavior evidence (static read-only binary inspection)
//! - Windows 11 26100.863 `win32kbase.sys` (`ImageBase 0x1c0000000`):
//!   - `NtDCompositionGetFrameIdFromBatchId` (RVA `0x5e0c0`, helper `0x5e190`,
//!     channel lookup `0x5e840`):
//!     `(ULONG channel, ULONG batch_id, UINT64 *frame_id) -> NTSTATUS`.
//!     Null `frame_id` returns `STATUS_INVALID_PARAMETER` before channel lookup.
//!     Missing channel returns `STATUS_ACCESS_DENIED` (`0x5e974`) without writing
//!     `frame_id`. Live channels index a 128-entry ring (`batch_id & 0x7f`)
//!     populated when batches are confirmed into a composition frame (`0x8aa5f`
//!     in `NtDCompositionConfirmFrame`); matching zero-frame entries walk back
//!     to `batch_id - 1` while `batch_id > 1` (`0x5e1e3`). Both `STATUS_SUCCESS`
//!     and `STATUS_NOT_FOUND` (`0xC0000225`) probe and write `frame_id` (writing
//!     `0` on miss; fault returns `STATUS_ACCESS_VIOLATION` via `0x5e167`).
use super::composition;
use crate::kernel32::memory;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
};
use crate::types::NTSTATUS;
const BATCH_FRAME_RING_LEN: usize = 128;
const STATUS_NOT_FOUND: NTSTATUS = 0xc000_0225u32 as i32;

#[derive(Clone, Copy, Default)]
struct BatchFrameSlot {
    batch_id: u32,
    frame_id: u64,
}

pub(super) struct BatchHistory {
    slots: [BatchFrameSlot; BATCH_FRAME_RING_LEN],
    pending: usize,
}

impl Default for BatchHistory {
    fn default() -> Self {
        Self {
            slots: [BatchFrameSlot::default(); BATCH_FRAME_RING_LEN],
            pending: 0,
        }
    }
}

impl BatchHistory {
    pub(super) fn has_pending(&self) -> bool {
        self.pending != 0
    }

    pub(super) fn enqueue(&mut self) {
        self.pending = (self.pending + 1).min(BATCH_FRAME_RING_LEN);
    }

    pub(super) fn confirm(&mut self, mut batch_id: u32, frame_id: u64) {
        for _ in 0..std::mem::take(&mut self.pending) {
            self.slots[batch_id as usize % BATCH_FRAME_RING_LEN] =
                BatchFrameSlot { batch_id, frame_id };
            batch_id = if batch_id == 1 {
                u32::MAX
            } else {
                batch_id - 1
            };
        }
    }

    pub(super) fn lookup(&self, batch_id: u32) -> u64 {
        lookup_batch_frame(&self.slots, batch_id)
    }

    // Telemetry must not attribute a previous batch's frame to a new touch.
    pub(super) fn confirmed(&self, batch_id: u32) -> Option<u64> {
        let slot = &self.slots[batch_id as usize % BATCH_FRAME_RING_LEN];
        (batch_id != 0 && slot.batch_id == batch_id && slot.frame_id != 0).then_some(slot.frame_id)
    }
}

fn lookup_batch_frame(slots: &[BatchFrameSlot; BATCH_FRAME_RING_LEN], mut batch_id: u32) -> u64 {
    if batch_id == 0 {
        return 0;
    }
    // Mirrors win32kbase.sys (26100.863) RVA 0x5e190..0x5e1f2.
    for _ in 0..BATCH_FRAME_RING_LEN {
        let slot = slots[(batch_id as usize) & (BATCH_FRAME_RING_LEN - 1)];
        if slot.batch_id != batch_id {
            return 0;
        }
        if slot.frame_id != 0 {
            return slot.frame_id;
        }
        if batch_id <= 1 {
            return 0;
        }
        batch_id -= 1;
    }
    0
}

/// Queries the confirmed `COMPOSITION_FRAME_ID` for `(channel, batch_id)`.
pub unsafe extern "win64" fn NtDCompositionGetFrameIdFromBatchId(
    channel: u32,
    batch_id: u32,
    frame_id: *mut u64,
) -> NTSTATUS {
    if frame_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(fid) = composition::channel_frame_id(channel, batch_id) else {
        return STATUS_ACCESS_DENIED;
    };
    if !memory::guest_io_accessible(frame_id as usize, std::mem::size_of::<u64>(), true)
        || memory::write_guest_io_bytes(frame_id.cast(), &fid.to_le_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if fid != 0 {
        STATUS_SUCCESS
    } else {
        STATUS_NOT_FOUND
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dcomp::{self, frames};
    use crate::misc::win32u::dcomp52;
    use crate::teb;
    use crate::types::{BOOL, HANDLE, HRESULT, HWND, S_OK};
    use std::ffi::c_void;
    use std::ptr::null_mut;

    #[test]
    fn ring_lookup_walks_back_zero_frame_entries_and_stops_at_one() {
        let mut slots = [BatchFrameSlot::default(); BATCH_FRAME_RING_LEN];
        slots[1] = BatchFrameSlot {
            batch_id: 1,
            frame_id: 42,
        };
        slots[2] = BatchFrameSlot {
            batch_id: 2,
            frame_id: 0,
        };
        slots[3] = BatchFrameSlot {
            batch_id: 3,
            frame_id: 0,
        };
        assert_eq!(lookup_batch_frame(&slots, 0), 0);
        assert_eq!(lookup_batch_frame(&slots, 1), 42);
        assert_eq!(lookup_batch_frame(&slots, 2), 42);
        assert_eq!(lookup_batch_frame(&slots, 3), 42);
        assert_eq!(lookup_batch_frame(&slots, 4), 0);
        let history = BatchHistory { slots, pending: 0 };
        assert_eq!(history.confirmed(1), Some(42));
        assert_eq!(history.confirmed(2), None);
        assert_eq!(history.confirmed(1 + BATCH_FRAME_RING_LEN as u32), None);

        slots[1] = BatchFrameSlot {
            batch_id: 1,
            frame_id: 0,
        };
        assert_eq!(lookup_batch_frame(&slots, 1), 0);
        assert_eq!(lookup_batch_frame(&slots, 3), 0);
    }

    #[test]
    fn frame_id_from_batch_id_follows_channel_commits_dcomp_frames_and_eviction() {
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

            let mut dev: *mut c_void = null_mut();
            assert_eq!(
                dcomp::DCompositionCreateDevice(
                    null_mut(),
                    &dcomp::IID_IDCompositionDevice,
                    &mut dev
                ),
                S_OK
            );
            let vtbl = *(dev as *const *const usize);
            let dev_release: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute_copy(&*vtbl.add(2));
            let dev_commit: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute_copy(&*vtbl.add(3));
            let dev_create_target: unsafe extern "win64" fn(
                *mut c_void,
                HWND,
                BOOL,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute_copy(&*vtbl.add(6));

            let mut target: *mut c_void = null_mut();
            assert_eq!(
                dev_create_target(dev, 0x6810usize as HWND, 1, &mut target),
                S_OK
            );
            let target_vtbl = *(target as *const *const usize);
            let target_release: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute_copy(&*target_vtbl.add(2));

            let mut guard = [0xaau8; 10];
            let out = guard.as_mut_ptr().add(1).cast::<u64>();
            let sentinel = 0x1122_3344_5566_7788u64;
            out.write_unaligned(sentinel);

            teb::set_last_error(0x6801);

            // Null output fails before channel lookup; invalid channels leave output untouched.
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(0, 1, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, 1, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(0, 1, out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1 ^ 0x7fff, 1, out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(out.read_unaligned(), sentinel);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, 1, 0x10usize as *mut u64),
                STATUS_ACCESS_VIOLATION
            );

            // Batch 0 and uncommitted batch 1 write 0 and return STATUS_NOT_FOUND.
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, 0, out),
                STATUS_NOT_FOUND
            );
            assert_eq!(out.read_unaligned(), 0);
            out.write_unaligned(sentinel);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, 1, out),
                STATUS_NOT_FOUND
            );
            assert_eq!(out.read_unaligned(), 0);

            // Raw channel commit does not fabricate a frame before IDCompositionDevice::Commit.
            let mut b1 = 0u32;
            let mut in_sync = 1u8;
            assert_eq!(
                dcomp52::NtDCompositionCommitChannel(ch1, &mut b1, &mut in_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(b1, 1);
            out.write_unaligned(sentinel);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, b1, out),
                STATUS_NOT_FOUND
            );
            assert_eq!(out.read_unaligned(), 0);

            // Real DComp commit produces frame f1 and confirms ch1's pending batch b1.
            assert_eq!(dev_commit(dev), S_OK);
            let mut f1 = 0u64;
            assert_eq!(
                composition::NtDCompositionGetFrameId(
                    frames::COMPOSITION_FRAME_ID_CONFIRMED,
                    &mut f1
                ),
                STATUS_SUCCESS
            );
            assert!(f1 > 0);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, b1, out),
                STATUS_SUCCESS
            );
            assert_eq!(out.read_unaligned(), f1);
            assert_eq!((guard[0], guard[9]), (0xaa, 0xaa));

            // Returned frame ID resolves in NtDCompositionGetStatistics.
            let mut fstats = frames::CompositionFrameStats::default();
            let mut target_count = 0u32;
            assert_eq!(
                composition::NtDCompositionGetStatistics(
                    out,
                    &mut fstats,
                    0,
                    null_mut(),
                    &mut target_count
                ),
                STATUS_SUCCESS
            );
            assert_eq!(target_count, 1);

            // ch2 had no committed batches, so it still misses.
            out.write_unaligned(sentinel);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid2, 1, out),
                STATUS_NOT_FOUND
            );
            assert_eq!(out.read_unaligned(), 0);

            // Next batch on ch1 and first batch on ch2 stay unconfirmed until f2 commits.
            let mut b2 = 0u32;
            let mut c1 = 0u32;
            assert_eq!(
                dcomp52::NtDCompositionCommitChannel(ch1, &mut b2, &mut in_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(
                dcomp52::NtDCompositionCommitChannel(ch2, &mut c1, &mut in_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!((b2, c1), (2, 1));
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, b1, out),
                STATUS_SUCCESS
            );
            assert_eq!(out.read_unaligned(), f1);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, b2, out),
                STATUS_NOT_FOUND
            );
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid2, c1, out),
                STATUS_NOT_FOUND
            );
            assert_eq!(out.read_unaligned(), 0);

            assert_eq!(dev_commit(dev), S_OK);
            let mut f2 = 0u64;
            assert_eq!(
                composition::NtDCompositionGetFrameId(
                    frames::COMPOSITION_FRAME_ID_CONFIRMED,
                    &mut f2
                ),
                STATUS_SUCCESS
            );
            assert!(f2 > f1);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, b1, out),
                STATUS_SUCCESS
            );
            assert_eq!(out.read_unaligned(), f1);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, b2, out),
                STATUS_SUCCESS
            );
            assert_eq!(out.read_unaligned(), f2);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid2, c1, out),
                STATUS_SUCCESS
            );
            assert_eq!(out.read_unaligned(), f2);

            // 127 more batches on ch1 (3..=129) + frame f3 evict slot 1 (batch 1 -> 129).
            let mut last_b = 0u32;
            for _ in 0..127 {
                assert_eq!(
                    dcomp52::NtDCompositionCommitChannel(
                        ch1,
                        &mut last_b,
                        &mut in_sync,
                        0,
                        null_mut()
                    ),
                    STATUS_SUCCESS
                );
            }
            assert_eq!(last_b, 129);
            assert_eq!(dev_commit(dev), S_OK);
            let mut f3 = 0u64;
            assert_eq!(
                composition::NtDCompositionGetFrameId(
                    frames::COMPOSITION_FRAME_ID_CONFIRMED,
                    &mut f3
                ),
                STATUS_SUCCESS
            );
            assert!(f3 > f2);

            out.write_unaligned(sentinel);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, 1, out),
                STATUS_NOT_FOUND
            );
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, 2, out),
                STATUS_SUCCESS
            );
            assert_eq!(out.read_unaligned(), f2);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, 129, out),
                STATUS_SUCCESS
            );
            assert_eq!(out.read_unaligned(), f3);

            // Destroying ch1 invalidates queries on ch1 without touching output or ch2.
            assert_eq!(
                composition::NtDCompositionDestroyChannel(ch1),
                STATUS_SUCCESS
            );
            out.write_unaligned(sentinel);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid1, 129, out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(out.read_unaligned(), sentinel);
            assert_eq!(
                NtDCompositionGetFrameIdFromBatchId(cid2, c1, out),
                STATUS_SUCCESS
            );
            assert_eq!(out.read_unaligned(), f2);
            assert_eq!((guard[0], guard[9]), (0xaa, 0xaa));
            assert_eq!(teb::last_error(), 0x6801);

            assert_eq!(
                composition::NtDCompositionDestroyChannel(ch2),
                STATUS_SUCCESS
            );
            target_release(target);
            dev_release(dev);
        }
    }
}
