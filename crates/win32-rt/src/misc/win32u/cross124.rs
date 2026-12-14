//! Guest-local DirectComposition batch synchronization syscall (`win32u.dll`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `NtDCompositionSynchronize(channel: u32, out_sync_id: *mut u64) -> NTSTATUS`
//!
//! # Primary ABI & semantics evidence (static read-only retail PE + matching PDB)
//! - Retail x64 Windows 11 26100.863 `win32kbase.sys`
//!   (`sha256:b5bdd12c6a07f6340029d267be6ef5ffca16c7f24e15cb50e557e96906d89227`,
//!   PDB `6D76500C9E5AA59812CC93815DB95EA21`, `ImageBase 0x1c0000000`):
//!   - `NtDCompositionSynchronize` (RVA `0x5e760..0x5e837`):
//!     `(ULONG channel, ULONGLONG *out_sync_id) -> NTSTATUS`.
//!     Resolves and locks `channel` via
//!     `CApplicationChannel::ReferenceHandleAndLock` (`0x5e840`, missing/zero ->
//!     `STATUS_ACCESS_DENIED` `0xC0000022`, before output checks), preallocates
//!     the channel's next uncommitted `CBatch` (`0x5ea7c`), invokes
//!     `CSynchronizationManager::Synchronize` (`0x5e99c`) which rejects an
//!     already-synchronized pending batch (`batch+0x28 != NULL` ->
//!     `STATUS_ACCESS_DENIED` `0xC0000022`), atomically allocates a non-zero
//!     monotonic synchronization ID (skipping `0` on wrap) and inserts it into
//!     the session synchronization table (`GetSyncData` `0x5ec60`,
//!     `RtlInsertElementGenericTable`, OOM -> `STATUS_NO_MEMORY` `0xC0000017`),
//!     unlocks the channel, rejects `out_sync_id == NULL` with
//!     `STATUS_INVALID_PARAMETER` (`0xC000000D`), and probes/writes 8 bytes
//!     (`STATUS_ACCESS_VIOLATION` `0xC0000005` on fault).
//!   - `CSynchronizationManager::RemoveFromSynchronizationTable` (`0x8e634`):
//!     called from `CBatch::Clear` (`0x644f1`) when a committed or discarded
//!     batch is cleared, releasing the synchronization ID from the table.
//! - Retail x64 Windows 10 17763.802 `win32kbase.sys`
//!   (`sha256:0c1e5e494af0606c14a58a74888d60b117bd2d30c9323cc86beab1b9d3a47146`,
//!   PDB `D75775E475D914E54A6E50AE789310881`):
//!   - `NtDCompositionSynchronize` (`0x39d40..0x39e05`) and
//!     `CSynchronizationManager::Synchronize` (`0x39e0c`, cold paths `0xc719a`
//!     wrap-to-1 and `0xc71ab` duplicate -> `STATUS_ACCESS_DENIED`) confirm the
//!     identical 2-argument ABI, 64-bit monotonic non-zero counter, and duplicate
//!     pending-batch rejection.
//! - Retail x64 Windows 10 17763.592 `dcomp.dll`
//!   (`sha256:0ae9af544fdc5ba624f3dbd8a9ca3ed72ac293cdeaae1ccd5c4b104231115b54`,
//!   PDB `127D433736066D1C21F2B1B09140E23E1`):
//!   - `DirectComposition::CDevice::Commit` (`0x25184..0x2519d`) calls
//!     `__imp_NtDCompositionSynchronize(channel_u32, &sync_id_u64)`.
//! - Retail x64 `win32u.dll` syscall stubs:
//!   - `26100` (`sha256:e3d7c79a...`): ord 57, RVA `0x3a30`, syscall `0x113e`.
//!   - `17763` (`sha256:179289ab...`): ord 44, RVA `0x1810`, syscall `0x1040`.
//!
//! # Intentionally left unresolved (no genuine positive path in current runtime)
//! - `NtDCompositionAddCrossDeviceVisualChild` (`win32u.dll` 26100 ord 14 RVA
//!   `0x3510`/syscall `0x1115`, 17763 ord 10 RVA `0x13d0`/syscall `0x101e`;
//!   `win32kbase.sys` 26100 RVA `0x93970` ->
//!   `CApplicationChannel::AddCrossChannelVisualChild(IIIIHII)` `0x933f0`,
//!   `CreateSystemVisualForCrossChannelVisualChild` `0x92f74`,
//!   `CompleteAddCrossChannelVisualChild` `0x935f0`; `win32kbase.sys` 17763
//!   RVA `0x1ce0`; `dcomp.dll` `CResorceProxy_AddVisual` RVA `0x460b3`) and
//!   `NtDCompositionRemoveCrossDeviceVisualChild` (`win32u.dll` 26100 ord 48 RVA
//!   `0x3930`/syscall `0x1136`, 17763 ord 38 RVA `0x1750`/syscall `0x103a`;
//!   `win32kbase.sys` 26100 RVA `0x93a70` ->
//!   `CApplicationChannel::RemoveCrossChannelVisualChild(IIII)` `0x93a88`,
//!   `GetSystemVisualFromCrossChannelVisualChild` `0x939a0`,
//!   `CompleteRemoveCrossChannelVisualChild` `0x1a2d5c`; `win32kbase.sys` 17763
//!   RVA `0x1b90`; `dcomp.dll` `CResorceProxy_RemoveVisual` RVA `0xedb1`):
//!   - Both syscalls strictly require live 1-based `u32` `CVisualMarshaler`
//!     resource handles inside each channel's `CResourceTable` (`0x93616..0x9367c`,
//!     `0x92f8f..0x93138`, `0x1a2d7c..0x1a2e52`: absent/zero ->
//!     `STATUS_ACCESS_DENIED`, non-visual such as `CSharedSectionMarshaler` ->
//!     `STATUS_INVALID_PARAMETER`) plus matching per-channel `CConnection*`
//!     (`0x28(ch)` equality at `0x93586`, `0x9359a`, `0x93b20`).
//!   - Exhaustive call-graph inspection of `??0CVisualMarshaler` (`0x92810`,
//!     `0x9286c`) in `win32kbase.sys` 26100.863 proves that user mode can only
//!     populate `CVisualMarshaler` entries in a `CApplicationChannel` resource
//!     table via `NtDCompositionProcessChannelBatchBuffer` (`0x5f320` ->
//!     `ProcessCommandBufferIterator` `0x5f560`), which is currently unimplemented
//!     (`wine_unavailable::raise`) and out of scope here. Meanwhile `dcomp.dll`'s
//!     in-process `DCompDeviceObj`/`VisualInner` graph does not allocate or expose
//!     `win32u` channel resource IDs.
//!   - Implementing either syscall honestly without `NtDCompositionProcessChannelBatchBuffer`
//!     would be 100% failure-only for every reachable guest input, while
//!     auto-creating visuals for arbitrary integers would fabricate nonexistent
//!     channel resources. Both are therefore left unresolved.
//!
//! # Documented limits
//! - Process-local guest `CSynchronizationManager` table only; there is no
//!   external `dwm.exe` compositor or `NtTokenManagerCreateCompositionTokenHandle`
//!   cross-process token consumer.
//! - Rejecting `out_sync_id == NULL` or an unwritable output pointer rolls back
//!   / avoids marking the channel's uncommitted batch as synchronized so a
//!   faulting probe never leaves the channel wedged.

use super::composition;
use crate::kernel32::memory;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS,
};
use crate::types::NTSTATUS;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

const MAX_TRACKED_CHANNELS: usize = 4096;
const PRUNE_THRESHOLD: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChannelSyncPhase {
    InFlight,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChannelSyncSlot {
    batch_id: u32,
    sync_id: u64,
    phase: ChannelSyncPhase,
}

#[derive(Default)]
struct SyncManagerState {
    next_sync_id: u64,
    by_channel: HashMap<u32, ChannelSyncSlot>,
    active_sync_ids: HashMap<u64, u32>,
}

impl SyncManagerState {
    fn alloc_sync_id(&mut self) -> u64 {
        loop {
            self.next_sync_id = self.next_sync_id.wrapping_add(1);
            if self.next_sync_id != 0 && !self.active_sync_ids.contains_key(&self.next_sync_id) {
                return self.next_sync_id;
            }
        }
    }

    fn remove_channel(&mut self, channel: u32) -> Option<ChannelSyncSlot> {
        let removed = self.by_channel.remove(&channel)?;
        if self.active_sync_ids.get(&removed.sync_id) == Some(&channel) {
            self.active_sync_ids.remove(&removed.sync_id);
        }
        Some(removed)
    }

    fn retire_if_committed(&mut self, channel: u32, current_batch_id: u32) {
        if let Some(slot) = self.by_channel.get(&channel).copied() {
            if slot.phase == ChannelSyncPhase::Pending && slot.batch_id != current_batch_id {
                self.remove_channel(channel);
            }
        }
    }
}

static SYNC_STATE: LazyLock<Mutex<SyncManagerState>> = LazyLock::new(Default::default);

/// Eagerly retires pending synchronization state when a channel is destroyed in
/// `composition::NtDCompositionDestroyChannel`. Never acquires `CHANNELS`.
pub(super) fn retire_channel(channel: u32) {
    if channel == 0 {
        return;
    }
    let mut state = SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.remove_channel(channel);
}

/// Eagerly retires a channel's pending synchronization ID when its batch is
/// committed in `composition::commit_channel` (mirroring `CBatch::Clear` ->
/// `CSynchronizationManager::RemoveFromSynchronizationTable`).
///
/// Call outside CHANNELS. A later batch may already have synchronized
/// before this commit hook runs, so never discard by channel alone.
pub(super) fn on_channel_commit(channel: u32) {
    let mut state = SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(batch) = composition::channel_batch_id(channel) {
        state.retire_if_committed(channel, batch);
    }
}

/// Prunes entries belonging to channels destroyed without calling
/// `retire_channel`, querying `composition::channel_batch_id` strictly outside
/// `SYNC_STATE` so lock orders never nest.
fn prune_dead_channels() {
    let candidates: Vec<(u32, u32)> = {
        let state = SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
        state
            .by_channel
            .iter()
            .filter_map(|(&cid, slot)| {
                (slot.phase == ChannelSyncPhase::Pending).then_some((cid, slot.batch_id))
            })
            .collect()
    };
    if candidates.is_empty() {
        return;
    }
    let stale: Vec<(u32, u32)> = candidates
        .into_iter()
        .filter(|&(cid, batch_id)| composition::channel_batch_id(cid) != Some(batch_id))
        .collect();
    if stale.is_empty() {
        return;
    }
    let mut state = SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
    for (cid, expected_batch) in stale {
        if let Some(slot) = state.by_channel.get(&cid).copied() {
            if slot.phase == ChannelSyncPhase::Pending && slot.batch_id == expected_batch {
                state.remove_channel(cid);
            }
        }
    }
}

#[inline]
fn guest_out_u64_writable(ptr: *mut u64) -> bool {
    let addr = ptr as usize;
    addr != 0
        && addr.checked_add(std::mem::size_of::<u64>()).is_some()
        && memory::guest_io_accessible(addr, std::mem::size_of::<u64>(), true)
}

/// Assigns a unique, strictly monotonic non-zero 64-bit synchronization ID to
/// `channel`'s current uncommitted batch (`win32kbase!NtDCompositionSynchronize`).
///
/// - Missing, zero, or destroyed `channel` returns `STATUS_ACCESS_DENIED`
///   without touching `out_sync_id`.
/// - Calling again on the same channel before `NtDCompositionCommitChannel`
///   advances its batch returns `STATUS_ACCESS_DENIED`.
/// - `out_sync_id == NULL` on a live unsynchronized channel returns
///   `STATUS_INVALID_PARAMETER` without locking the pending batch.
/// - Unwritable, read-only, or guard-page-straddling `out_sync_id` returns
///   `STATUS_ACCESS_VIOLATION` with full rollback of the in-flight reservation.
/// - Guest output is probed, pinned/revalidated, and written unaligned outside
///   all internal locks, preserving caller `LastError`.
pub unsafe extern "win64" fn NtDCompositionSynchronize(
    channel: u32,
    out_sync_id: *mut u64,
) -> NTSTATUS {
    if channel == 0 {
        return STATUS_ACCESS_DENIED;
    }

    // Match retail win32kbase order: reject an already-synchronized (or
    // concurrently synchronizing) pending batch with STATUS_ACCESS_DENIED
    // before probing output pointers.
    let need_prune = {
        let mut state = SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(batch_id) = composition::channel_batch_id(channel) else {
            return STATUS_ACCESS_DENIED;
        };
        state.retire_if_committed(channel, batch_id);
        if state.by_channel.contains_key(&channel) {
            return STATUS_ACCESS_DENIED;
        }
        state.by_channel.len() >= PRUNE_THRESHOLD
    };

    if out_sync_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest_out_u64_writable(out_sync_id) {
        return STATUS_ACCESS_VIOLATION;
    }

    if need_prune {
        prune_dead_channels();
    }

    // Re-check live channel and reserve an exclusive InFlight slot for this
    // channel's uncommitted batch before copying out to guest memory.
    let (sync_id, current_batch) = {
        let mut state = SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(current_batch) = composition::channel_batch_id(channel) else {
            return STATUS_ACCESS_DENIED;
        };
        state.retire_if_committed(channel, current_batch);
        if state.by_channel.contains_key(&channel) {
            return STATUS_ACCESS_DENIED;
        }
        if state.by_channel.len() >= MAX_TRACKED_CHANNELS {
            return STATUS_NO_MEMORY;
        }
        let id = state.alloc_sync_id();
        state.by_channel.insert(
            channel,
            ChannelSyncSlot {
                batch_id: current_batch,
                sync_id: id,
                phase: ChannelSyncPhase::InFlight,
            },
        );
        state.active_sync_ids.insert(id, channel);
        (id, current_batch)
    };

    // Revalidate writable guest memory immediately before copyout, strictly
    // outside all locks.
    let copy_ok = guest_out_u64_writable(out_sync_id)
        && memory::write_guest_io_bytes(out_sync_id.cast(), &sync_id.to_le_bytes()).is_ok();

    if !copy_ok {
        let mut state = SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = state.by_channel.get(&channel).copied() {
            if slot.phase == ChannelSyncPhase::InFlight && slot.sync_id == sync_id {
                state.remove_channel(channel);
            }
        }
        return STATUS_ACCESS_VIOLATION;
    }

    // Finalize InFlight -> Pending only if the channel is still live on the
    // exact same uncommitted batch; otherwise retire cleanly without zombies.
    let mut state = SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let live_batch = composition::channel_batch_id(channel);
    if let Some(slot) = state.by_channel.get_mut(&channel) {
        if slot.phase == ChannelSyncPhase::InFlight && slot.sync_id == sync_id {
            if live_batch == Some(current_batch) {
                slot.phase = ChannelSyncPhase::Pending;
            } else {
                state.remove_channel(channel);
            }
        }
    }

    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::win32u::{dcomp52, dconn};
    use crate::teb;
    use crate::types::{FALSE, HANDLE};
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::{Arc, Barrier};

    const PAGE_STRIDE: usize = 0x4000;
    static TEST_SERIAL: LazyLock<Mutex<()>> = LazyLock::new(Default::default);

    struct ChannelFixture {
        handle: HANDLE,
        id: u32,
    }

    impl ChannelFixture {
        unsafe fn new() -> Self {
            let mut ch: HANDLE = null_mut();
            let mut sz: usize = 0x1000;
            let mut map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch, &mut sz, &mut map),
                STATUS_SUCCESS
            );
            assert!(!ch.is_null() && !map.is_null());
            Self {
                handle: ch,
                id: ch as usize as u32,
            }
        }

        unsafe fn destroy(mut self) {
            if !self.handle.is_null() {
                assert_eq!(
                    composition::NtDCompositionDestroyChannel(self.handle),
                    STATUS_SUCCESS
                );
                retire_channel(self.id);
                self.handle = null_mut();
            }
        }
    }

    impl Drop for ChannelFixture {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = composition::NtDCompositionDestroyChannel(self.handle);
                }
                retire_channel(self.id);
                self.handle = null_mut();
            }
        }
    }

    fn is_sync_id_active(sync_id: u64) -> bool {
        SYNC_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_sync_ids
            .contains_key(&sync_id)
    }

    #[test]
    fn synchronize_validation_guard_pages_and_odd_alignment() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ch = ChannelFixture::new();
            teb::set_last_error(0x1240_0001);

            let mut guard = [0xaau8; 10];
            let odd_out = guard.as_mut_ptr().add(1).cast::<u64>();
            let sentinel = 0xdead_beef_cafe_babeu64;
            odd_out.write_unaligned(sentinel);

            // Invalid / zero / unknown channels fail with STATUS_ACCESS_DENIED
            // before output validation and leave caller memory untouched.
            assert_eq!(NtDCompositionSynchronize(0, odd_out), STATUS_ACCESS_DENIED);
            assert_eq!(NtDCompositionSynchronize(0, null_mut()), STATUS_ACCESS_DENIED);
            assert_eq!(
                NtDCompositionSynchronize(0, 0x10usize as *mut u64),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionSynchronize(ch.id ^ 0x7fff, odd_out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionSynchronize(ch.id ^ 0x7fff, null_mut()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(odd_out.read_unaligned(), sentinel);
            assert_eq!((guard[0], guard[9]), (0xaa, 0xaa));

            // Null output on live unsynchronized channel returns STATUS_INVALID_PARAMETER
            // without locking the pending batch.
            assert_eq!(
                NtDCompositionSynchronize(ch.id, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(teb::last_error(), 0x1240_0001);

            // Guard-page (0x4000 stride) straddle, PAGE_NOACCESS, PAGE_READONLY,
            // and pointer wraparound all fail with STATUS_ACCESS_VIOLATION without
            // mutating memory or locking the pending batch.
            let pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pair.is_null());
            let mut old_prot: u32 = 0;
            assert_ne!(
                VirtualProtect(
                    pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );

            let ro = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!ro.is_null());
            ro.cast::<u64>().write_unaligned(sentinel);
            assert_ne!(
                VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );

            teb::set_last_error(0x1240_0001);

            let tail4 = pair.add(PAGE_STRIDE - 4);
            std::ptr::write_bytes(tail4, 0x5c, 4);
            assert_eq!(
                NtDCompositionSynchronize(ch.id, pair.add(PAGE_STRIDE).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionSynchronize(ch.id, tail4.cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionSynchronize(ch.id, pair.add(PAGE_STRIDE - 1).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(std::slice::from_raw_parts(tail4, 4), &[0x5c, 0x5c, 0x5c, 0x5c]);

            assert_eq!(
                NtDCompositionSynchronize(ch.id, ro.cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(ro.cast::<u64>().read_unaligned(), sentinel);

            assert_eq!(
                NtDCompositionSynchronize(ch.id, (usize::MAX - 3) as *mut u64),
                STATUS_ACCESS_VIOLATION
            );

            // First genuine positive call on odd-aligned (+1) output succeeds.
            assert_eq!(NtDCompositionSynchronize(ch.id, odd_out), STATUS_SUCCESS);
            let id1 = odd_out.read_unaligned();
            assert_ne!(id1, 0);
            assert!(is_sync_id_active(id1));
            assert_eq!((guard[0], guard[9]), (0xaa, 0xaa));
            assert_eq!(teb::last_error(), 0x1240_0001);

            // Exact end of writable page immediately before PAGE_NOACCESS succeeds after commit.
            let mut batch_id: u32 = 0;
            let mut in_sync: u8 = 1;
            assert_eq!(
                dcomp52::NtDCompositionCommitChannel(
                    ch.handle,
                    &mut batch_id,
                    &mut in_sync,
                    0,
                    null_mut()
                ),
                STATUS_SUCCESS
            );
            let edge_out = pair.add(PAGE_STRIDE - 8).cast::<u64>();
            edge_out.write_unaligned(0);
            assert_eq!(NtDCompositionSynchronize(ch.id, edge_out), STATUS_SUCCESS);
            let id2 = edge_out.read_unaligned();
            assert!(id2 > id1);
            assert!(!is_sync_id_active(id1));
            assert!(is_sync_id_active(id2));

            assert_eq!(teb::last_error(), 0x1240_0001);

            assert_ne!(VirtualFree(ro.cast(), 0, MEM_RELEASE), 0);
            assert_ne!(VirtualFree(pair.cast(), 0, MEM_RELEASE), 0);
            ch.destroy();
            assert!(!is_sync_id_active(id2));
        }
    }

    #[test]
    fn synchronize_batch_lifecycle_duplicate_release_commit_and_destroy() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ch1 = ChannelFixture::new();
            let ch2 = ChannelFixture::new();
            assert_ne!(ch1.id, ch2.id);

            teb::set_last_error(0x1240_0002);

            let mut id1 = 0u64;
            assert_eq!(NtDCompositionSynchronize(ch1.id, &mut id1), STATUS_SUCCESS);
            assert_ne!(id1, 0);
            assert!(is_sync_id_active(id1));

            // Duplicate synchronize before commit fails with STATUS_ACCESS_DENIED
            // without touching output (including when output is NULL).
            let mut dup_out = 0x5555_6666_7777_8888u64;
            assert_eq!(
                NtDCompositionSynchronize(ch1.id, &mut dup_out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(dup_out, 0x5555_6666_7777_8888u64);
            assert_eq!(
                NtDCompositionSynchronize(ch1.id, null_mut()),
                STATUS_ACCESS_DENIED
            );

            // ReleaseAllResources does not commit the pending batch, so ch1 remains synchronized.
            let mut section: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateAndBindSharedSection(ch1.id, 1, 0x1000, &mut section),
                STATUS_SUCCESS
            );
            let mut pending: u8 = 0xaa;
            assert_eq!(
                dcomp52::NtDCompositionReleaseAllResources(ch1.id, &mut pending),
                STATUS_SUCCESS
            );
            assert_eq!(pending, 0);
            assert_ne!(CloseHandle(section), 0);
            assert_eq!(
                NtDCompositionSynchronize(ch1.id, &mut dup_out),
                STATUS_ACCESS_DENIED
            );
            assert!(is_sync_id_active(id1));

            // Channel 2 is independent and receives a strictly greater ID.
            let mut id2 = 0u64;
            assert_eq!(NtDCompositionSynchronize(ch2.id, &mut id2), STATUS_SUCCESS);
            assert!(id2 > id1);
            assert_eq!(
                NtDCompositionSynchronize(ch2.id, &mut dup_out),
                STATUS_ACCESS_DENIED
            );

            // Connection create/destroy and channel connection-ID slots interoperate cleanly.
            assert_eq!(
                composition::NtDCompositionSetChannelConnectionId(ch1.id, FALSE, 0x1122_3344),
                STATUS_SUCCESS
            );
            let mut conn: HANDLE = null_mut();
            let created_conn =
                dconn::NtDCompositionCreateConnection(FALSE, null_mut(), &mut conn)
                    == STATUS_SUCCESS;

            // Commit ch1 -> advances batch; next Synchronize on ch1 succeeds while ch2 stays armed.
            let mut b1 = 0u32;
            let mut in_sync = 1u8;
            assert_eq!(
                dcomp52::NtDCompositionCommitChannel(ch1.handle, &mut b1, &mut in_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(b1, 1);
            assert_eq!(in_sync, 0);
            on_channel_commit(ch1.id);
            assert!(!is_sync_id_active(id1));
            assert!(is_sync_id_active(id2));

            let mut id3 = 0u64;
            assert_eq!(NtDCompositionSynchronize(ch1.id, &mut id3), STATUS_SUCCESS);
            assert!(id3 > id2);
            assert_eq!(
                NtDCompositionSynchronize(ch2.id, &mut dup_out),
                STATUS_ACCESS_DENIED
            );

            if created_conn {
                assert_eq!(dconn::NtDCompositionDestroyConnection(conn), STATUS_SUCCESS);
            }

            // Destroying ch1 retires its sync state and rejects future calls, while ch2 stays live.
            let ch1_id = ch1.id;
            ch1.destroy();
            assert!(!is_sync_id_active(id3));
            dup_out = 0x1111_2222_3333_4444u64;
            assert_eq!(
                NtDCompositionSynchronize(ch1_id, &mut dup_out),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(dup_out, 0x1111_2222_3333_4444u64);

            let mut b2 = 0u32;
            assert_eq!(
                dcomp52::NtDCompositionCommitChannel(ch2.handle, &mut b2, &mut in_sync, 0, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(b2, 1);
            let mut id4 = 0u64;
            assert_eq!(NtDCompositionSynchronize(ch2.id, &mut id4), STATUS_SUCCESS);
            assert!(id4 > id3);
            assert!(!is_sync_id_active(id2));
            assert!(is_sync_id_active(id4));

            assert_eq!(teb::last_error(), 0x1240_0002);
            ch2.destroy();
            assert!(!is_sync_id_active(id4));
        }
    }

    #[test]
    fn synchronize_concurrent_race_reentrancy_prune_and_wraparound() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. Counter wraparound skips 0 and active IDs.
            let mut local = SyncManagerState {
                next_sync_id: u64::MAX - 1,
                by_channel: HashMap::new(),
                active_sync_ids: HashMap::from([(1u64, 99u32)]),
            };
            assert_eq!(local.alloc_sync_id(), u64::MAX);
            assert_eq!(local.alloc_sync_id(), 2);

            // 2. Concurrent race on the same live channel: exactly 1 winner, N-1 STATUS_ACCESS_DENIED.
            let ch = ChannelFixture::new();
            let cid = ch.id;
            let threads = 4usize;
            let barrier = Arc::new(Barrier::new(threads));
            let mut handles = Vec::with_capacity(threads);
            for _ in 0..threads {
                let b = Arc::clone(&barrier);
                handles.push(std::thread::spawn(move || {
                    let sentinel = 0xfeed_face_0000_1234u64;
                    let mut out = sentinel;
                    b.wait();
                    let status = NtDCompositionSynchronize(cid, &mut out);
                    (status, out, sentinel)
                }));
            }
            let mut winners = 0usize;
            let mut denied = 0usize;
            let mut winning_id = 0u64;
            for h in handles {
                let (status, out, sentinel) = h.join().unwrap();
                if status == STATUS_SUCCESS {
                    winners += 1;
                    assert_ne!(out, 0);
                    winning_id = out;
                } else {
                    assert_eq!(status, STATUS_ACCESS_DENIED);
                    assert_eq!(out, sentinel);
                    denied += 1;
                }
            }
            assert_eq!(winners, 1);
            assert_eq!(denied, threads - 1);
            assert!(is_sync_id_active(winning_id));

            // 3. Reentrancy / InFlight reservation blocks overlapping calls and retires cleanly.
            let ch_inflight = ChannelFixture::new();
            let inflight_id = {
                let mut state = SYNC_STATE.lock().unwrap_or_else(|e| e.into_inner());
                let id = state.alloc_sync_id();
                state.by_channel.insert(
                    ch_inflight.id,
                    ChannelSyncSlot {
                        batch_id: 0,
                        sync_id: id,
                        phase: ChannelSyncPhase::InFlight,
                    },
                );
                state.active_sync_ids.insert(id, ch_inflight.id);
                id
            };
            let mut probe = 0x7777u64;
            assert_eq!(
                NtDCompositionSynchronize(ch_inflight.id, &mut probe),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(probe, 0x7777u64);
            retire_channel(ch_inflight.id);
            assert!(!is_sync_id_active(inflight_id));
            assert_eq!(
                NtDCompositionSynchronize(ch_inflight.id, &mut probe),
                STATUS_SUCCESS
            );
            assert_ne!(probe, 0);
            ch_inflight.destroy();

            // 4. Dead-channel lazy prune cleans up destroyed channels even without retire_channel.
            let mut raw_ch: HANDLE = null_mut();
            let mut sz: usize = 0x1000;
            let mut map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut raw_ch, &mut sz, &mut map),
                STATUS_SUCCESS
            );
            let raw_id = raw_ch as usize as u32;
            let mut raw_sync = 0u64;
            assert_eq!(NtDCompositionSynchronize(raw_id, &mut raw_sync), STATUS_SUCCESS);
            assert!(is_sync_id_active(raw_sync));
            assert_eq!(
                composition::NtDCompositionDestroyChannel(raw_ch),
                STATUS_SUCCESS
            );
            prune_dead_channels();
            assert!(!is_sync_id_active(raw_sync));

            ch.destroy();
            assert!(!is_sync_id_active(winning_id));
        }
    }
}
