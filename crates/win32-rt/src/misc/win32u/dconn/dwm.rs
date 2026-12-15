//! Historical CDwmChannel on the local explicit-frame transport. AMD64
//! win32kbase 19041.1526: ba1b0, 506e0, 4f660, 76948, 73d40 and 4fcb4.
//! Type 8 carries the caller's opaque batch ID, not application commands.
use super::super::share286::{MIL_RESOURCE_TYPE_REGION_GEOMETRY, MIL_RESOURCE_TYPE_VISUAL};
use super::{composition, resolve_shared_handle, DCompSyncObject, SharedResourceObject, SESSION};
use crate::handles;
use crate::kernel32::{guest::OutputBatch, memory::ReadOnlyBatchView};
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NO_MEMORY, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::thread::defer_lock;
use crate::types::{HANDLE, NTSTATUS};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(super) mod application;

const MAX_CHANNELS: usize = 32;
const MAX_BATCHES: usize = 128;
const MAX_REFS: usize = 64;

#[derive(Default)]
struct Channel {
    submitted: bool,
    pins: Vec<Arc<SharedResourceObject>>,
    returned: Vec<Fragment>,
}

struct Batch {
    application: Option<application::Packet>,
    channel: u32,
    first: bool,
    // None is a disconnect. Zero is a valid opaque batch ID.
    value: Option<u64>,
    sync: Option<Arc<DCompSyncObject>>,
    pins: Vec<Arc<SharedResourceObject>>,
}

// The user view and resource pins survive confirmation until the channel
// next allocates a fragment. Never read ownership data from the user view.
struct Fragment {
    _view: Option<ReadOnlyBatchView>,
    _pins: Vec<Arc<SharedResourceObject>>,
}

struct Delivery {
    application: Option<application::Packet>,
    frame: u64,
    _connect: Option<ReadOnlyBatchView>,
    channel: u32,
    fragment: Fragment,
}

#[derive(Default)]
pub(super) struct DwmQueue {
    // Channel 1 is created with the session. Its immutable connect views
    // stay mapped until disconnect, even after a zero-ID retrieval.
    system_pending: bool,
    system_views: Option<[ReadOnlyBatchView; 2]>,
    applications: HashMap<u32, application::Channel>,
    channels: HashMap<u32, Channel>,
    waiting: Vec<Batch>,
    ready: Vec<Batch>,
    retrieved: Vec<Delivery>,
}

impl DwmQueue {
    pub(super) fn connect_system(&mut self) {
        self.system_pending = true;
    }

    // Reserve room for each live channel's disconnect record, even when
    // unconfirmed frames and deferred syncs have filled the queue.
    fn full(&self, reuse: Option<u32>) -> bool {
        self.used(reuse) >= MAX_BATCHES
    }

    fn used(&self, reuse: Option<u32>) -> usize {
        self.channels.len() + self.applications.len() + self.waiting.len() + self.ready.len() + self.retrieved.len()
            + self.channels.iter().filter(|(id, _)| Some(**id) != reuse)
                .map(|(_, channel)| channel.returned.len()).sum::<usize>()
    }

    fn channel(&mut self, id: u32) -> Result<&mut Channel, NTSTATUS> {
        self.channels.get_mut(&id).ok_or_else(|| {
            if composition::channel_batch_id(id).is_some() {
                STATUS_INVALID_PARAMETER
            } else {
                STATUS_ACCESS_DENIED
            }
        })
    }

    pub(super) fn has_waiting_groups(&self) -> bool {
        self.waiting.iter().any(|b| b.application.is_none() && b.sync.is_some())
    }

    pub(super) fn blocked_groups(&self) -> composition::BlockedGroups {
        // Application dependencies are already represented in CHANNELS.
        composition::blocked_groups(self.waiting.iter().filter(|b| b.application.is_none())
            .filter_map(|b| b.sync.as_ref().map(|s| (b.channel, s))))
    }

    // Preserve deliverable prefixes and already staged frames. A cancelled
    // historical first batch never introduced the channel to the consumer.
    fn cancel_blocked(&mut self, id: u32) -> bool {
        let groups = self.blocked_groups();
        let mut blocked = false;
        let mut cancelled_open = false;
        self.waiting.retain(|batch| {
            if batch.channel != id {
                return true;
            }
            blocked |= batch.sync.as_ref().is_some_and(|s| groups.contains(&Arc::as_ptr(s)));
            cancelled_open |= blocked && batch.first;
            !blocked
        });
        cancelled_open
    }

    pub(super) fn begin(&mut self) -> bool {
        let deferred = self.blocked_groups();
        let mut blocked = HashSet::new();
        for batch in std::mem::take(&mut self.waiting) {
            if batch.sync.as_ref().is_some_and(|s| deferred.contains(&Arc::as_ptr(s))) {
                blocked.insert(batch.channel);
            }
            if blocked.contains(&batch.channel) {
                self.waiting.push(batch);
            } else {
                self.ready.push(batch);
            }
        }
        !self.waiting.is_empty()
    }

    // Unretrieved fragments never had a guest mapping. Keep their pins
    // until reuse. A dropped first batch has not announced this channel.
    pub(super) fn discard_ready(&mut self) {
        // An undelivered application create/release is a prerequisite of
        // later deltas. Return that stream to the front, in original order.
        let mut retry = Vec::new();
        for batch in self.ready.drain(..) {
            if batch.application.is_some() {
                retry.push(batch);
                continue;
            }
            if let Some(channel) = self.channels.get_mut(&batch.channel) {
                channel.returned.push(Fragment { _view: None, _pins: batch.pins });
            }
            if batch.first {
                if let Some(next) = self.waiting.iter_mut().find(|b| b.channel == batch.channel) {
                    if next.value.is_some() {
                        next.first = true;
                    } else {
                        self.waiting.retain(|b| b.channel != batch.channel);
                    }
                } else if let Some(channel) = self.channels.get_mut(&batch.channel) {
                    channel.submitted = false;
                }
            }
        }
        retry.append(&mut self.waiting);
        self.waiting = retry;
    }

    pub(super) fn retrieve(&mut self, frame: u64) -> Option<usize> {
        // Link from the tail so each mapping can be published read-only
        // once. A failed allocation drops the staged views, not the queue.
        let mut next = 0;
        let count = if frame == 0 { 0 } else { self.ready.len() };
        let mut views = Vec::with_capacity(count);
        for batch in self.ready[..count].iter().rev() {
            let kind = if batch.value.is_some() { 8 } else { 6 };
            let view = match &batch.application {
                Some(packet) if batch.first => header(5, batch.channel, next, 1, packet.event())?,
                Some(packet) => packet.view(batch.channel, next)?,
                None => header(kind, batch.channel, next, batch.value.unwrap_or(0), 0)?,
            };
            next = view.base();
            let connect = if batch.first && batch.application.is_none() {
                // Each isolated session starts with exactly one executing
                // guest process. Its ordinal remains stable on reconnect.
                const INITIAL_PROCESS_SEQUENCE: u64 = 1;
                let open = header(5, batch.channel, next, INITIAL_PROCESS_SEQUENCE, 0)?;
                next = open.base();
                Some(open)
            } else {
                None
            };
            views.push((view, connect));
        }
        if self.system_pending {
            // 26100 239f2c -> 1b8d84 -> a91d0, 63a4e: a system channel
            // has no notification event and always precedes app opens.
            let desc = application::system_description(next)?;
            let open = header(5, 1, desc.base(), 1, 0)?;
            next = open.base();
            self.system_views = Some([open, desc]);
            self.system_pending = false;
        }
        for (batch, (view, connect)) in self.ready.drain(..count).zip(views.into_iter().rev()) {
            self.retrieved.push(Delivery {
                application: batch.application,
                frame,
                _connect: connect,
                channel: batch.channel,
                fragment: Fragment { _view: Some(view), _pins: batch.pins },
            });
        }
        Some(next)
    }

    pub(super) fn confirm(&mut self, frame: u64) {
        // Confirmation returns previously retrieved fragments, including
        // discarded frames, but cannot revoke a later drain's mappings.
        let count = self.retrieved.partition_point(|item| item.frame <= frame);
        for delivery in self.retrieved.drain(..count) {
            if let Some(packet) = delivery.application {
                if let Some(batch_id) = packet.batch_id.filter(|_| delivery.frame == frame) {
                    composition::confirm_explicit(delivery.channel, batch_id, delivery.frame);
                }
                continue;
            }
            if let Some(channel) = self.channels.get_mut(&delivery.channel) {
                channel.returned.push(delivery.fragment);
            }
        }
    }
}

fn header(kind: u32, channel: u32, next: usize, value: u64, event: usize) -> Option<ReadOnlyBatchView> {
    ReadOnlyBatchView::new(|_| {
        let mut bytes = vec![0; 40];
        bytes[..4].copy_from_slice(&kind.to_le_bytes());
        bytes[4..8].copy_from_slice(&40u32.to_le_bytes());
        bytes[8..16].copy_from_slice(&next.to_le_bytes());
        bytes[16..20].copy_from_slice(&channel.to_le_bytes());
        if kind == 5 {
            bytes[20..24].copy_from_slice(&std::process::id().to_le_bytes());
            bytes[32..40].copy_from_slice(&event.to_le_bytes());
        }
        bytes[24..32].copy_from_slice(&value.to_le_bytes());
        if kind == 8 {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes
    })
}

pub(in crate::misc::win32u) fn is_dwm_channel(id: u32) -> bool {
    defer_lock(&SESSION).transport.dwm.channels.contains_key(&id)
}

pub(in crate::misc::win32u) fn destroy_dwm_channel(id: u32) -> bool {
    let mut session = defer_lock(&SESSION);
    let queue = &mut session.transport.dwm;
    let Some(ch) = queue.channels.remove(&id) else {
        return false;
    };
    if ch.submitted && !queue.cancel_blocked(id) {
        queue.waiting.push(Batch {
            application: None,
            channel: id,
            first: false,
            value: None,
            sync: None,
            pins: Vec::new(),
        });
        if let Some(peer) = &session.connection {
            peer.signal();
        }
    }
    true
}

pub unsafe extern "win64" fn NtDCompositionCreateDwmChannel(out: *mut u32) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(output) = OutputBatch::capture([(out as usize, 4)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let mut session = defer_lock(&SESSION);
    if !session.connected() {
        return STATUS_ACCESS_DENIED;
    }
    let queue = &mut session.transport.dwm;
    if queue.channels.len() >= MAX_CHANNELS || queue.full(None) {
        return STATUS_NO_MEMORY;
    }
    let Some(id) = composition::alloc_channel_id() else {
        return STATUS_NO_MEMORY;
    };
    if !output.publish([&id.to_le_bytes()]) {
        return STATUS_ACCESS_VIOLATION;
    }
    queue.channels.insert(id, Channel::default());
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtDCompositionReferenceSharedResourceOnDwmChannel(
    id: u32,
    handle: HANDLE,
    ty: u32,
    system_channel: *mut u32,
    resource: *mut u32,
) -> NTSTATUS {
    let mut session = defer_lock(&SESSION);
    if !session.connected() {
        return STATUS_ACCESS_DENIED;
    }
    let ch = match session.transport.dwm.channel(id) {
        Ok(ch) => ch,
        Err(status) => return status,
    };
    let obj = match resolve_shared_handle(handle) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    // 19041 IsOfType (247430). Only the historical call uses these type
    // numbers; the shared handle itself comes from the local 26100 provider.
    let compatible = match obj.resource_type() {
        MIL_RESOURCE_TYPE_VISUAL => matches!(ty, 0xc3 | 0x85 | 0x70),
        MIL_RESOURCE_TYPE_REGION_GEOMETRY => matches!(ty, 0x8e | 0x41 | 0x85 | 0x70),
        _ => false,
    };
    if !compatible {
        return STATUS_ACCESS_DENIED;
    }
    let Ok(key) = u32::try_from(obj.id()) else {
        return STATUS_NO_MEMORY;
    };
    if ch.pins.len() >= MAX_REFS {
        return STATUS_NO_MEMORY;
    }
    // PreallocateNextBatch reuses a pending fragment. A copyout fault does
    // not cancel the reference; it retires with this fragment or its channel.
    if ch.pins.is_empty() {
        ch.returned.clear();
    }
    ch.pins.push(obj);
    let Some(out) = OutputBatch::capture([(system_channel as usize, 4), (resource as usize, 4)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if out.publish([&1u32.to_le_bytes(), &key.to_le_bytes()]) {
        STATUS_SUCCESS
    } else {
        STATUS_ACCESS_VIOLATION
    }
}

pub unsafe extern "win64" fn NtDCompositionSubmitDWMBatch(
    id: u32,
    value: u64,
    sync: HANDLE,
) -> NTSTATUS {
    let mut session = defer_lock(&SESSION);
    if !session.connected() {
        return STATUS_ACCESS_DENIED;
    }
    let queue = &mut session.transport.dwm;
    let full = queue.full(Some(id));
    let ch = match queue.channel(id) {
        Ok(ch) => ch,
        Err(status) => return status,
    };
    let sync = if sync.is_null() {
        None
    } else if let Some(obj) = handles::get_as::<DCompSyncObject>(sync) {
        (!obj.committed()).then_some(obj)
    } else if handles::get(sync).is_some() {
        return STATUS_OBJECT_TYPE_MISMATCH;
    } else {
        return STATUS_INVALID_HANDLE;
    };
    if full {
        return STATUS_NO_MEMORY;
    }
    ch.returned.clear();
    let batch = Batch {
        application: None,
        channel: id,
        first: !ch.submitted,
        value: Some(value),
        sync,
        pins: std::mem::take(&mut ch.pins),
    };
    ch.submitted = true;
    queue.waiting.push(batch);
    if let Some(peer) = &session.connection {
        peer.signal();
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::{NtDCompositionCreateConnection, NtDCompositionCreateSharedResourceHandle};
    use std::ptr::null_mut;

    #[test]
    fn mixed_sync_groups_release_together_after_blocking_channel_destruction() {
        use crate::misc::win32u::composition::{NtDCompositionCreateChannel, NtDCompositionDestroyChannel};
        use crate::kernel32::threads::{CreateEventW, WaitForSingleObject};
        unsafe {
            for destroy_dwm in [true, false] {
                let mut peer = null_mut();
                assert_eq!(NtDCompositionCreateConnection(1, null_mut(), &mut peer), 0);
                let mut dwm = 0;
                assert_eq!(NtDCompositionCreateDwmChannel(&mut dwm), 0);
                let (mut app, mut size, mut base) = (null_mut(), 4096, null_mut());
                assert_eq!(NtDCompositionCreateChannel(&mut app, &mut size, &mut base), 0);
                let id = app as usize as u32;
                let event = CreateEventW(null_mut(), 1, 0, std::ptr::null());
                assert_eq!(super::super::NtDCompositionSetChannelCommitCompletionEvent(id, event, 0), 0);
                let a = Arc::new(DCompSyncObject::new());
                let b = Arc::new(DCompSyncObject::new());
                let ha = handles::insert(a.clone());
                let hb = handles::insert(b.clone());
                if destroy_dwm {
                    assert_eq!(NtDCompositionSubmitDWMBatch(dwm, 11, ha), 0);
                } else {
                    assert_eq!(composition::commit_channel(id, Some(a.clone()), |_| true), Ok(1));
                }
                assert_eq!(NtDCompositionSubmitDWMBatch(dwm, 12, hb), 0);
                composition::commit_channel(id, Some(b.clone()), |_| true).unwrap();
                assert!(b.commit());
                assert_eq!(WaitForSingleObject(event, 0), 0x102);
                {
                    let mut session = defer_lock(&SESSION);
                    let queue = &mut session.transport.dwm;
                    assert!(queue.begin());
                    assert!(queue.ready.is_empty());
                }
                let dwm_handle = dwm as usize as HANDLE;
                assert_eq!(NtDCompositionDestroyChannel(if destroy_dwm { dwm_handle } else { app }), 0);
                assert_eq!(WaitForSingleObject(event, 0), if destroy_dwm { 0 } else { 0x102 });
                {
                    let mut session = defer_lock(&SESSION);
                    let queue = &mut session.transport.dwm;
                    assert!(!queue.begin());
                    assert_eq!(queue.ready.len(), usize::from(!destroy_dwm));
                    if !destroy_dwm {
                        assert_eq!(queue.ready[0].value, Some(12));
                    }
                }
                assert!(!a.committed());
                assert_eq!(NtDCompositionDestroyChannel(if destroy_dwm { app } else { dwm_handle }), 0);
                for handle in [event, ha, hb, peer] {
                    assert!(handles::close(handle));
                }
            }
        }
    }

    #[test]
    fn deferred_sync_blocks_earlier_group_members_and_later_disconnect() {
        let mut queue = DwmQueue::default();
        let a = Arc::new(DCompSyncObject::new());
        let b = Arc::new(DCompSyncObject::new());
        let batch = |channel, value, sync| Batch {
            application: None,
            channel, first: false, value, sync, pins: Vec::new(),
        };
        queue.waiting = vec![
            batch(3, Some(7), Some(b.clone())),
            batch(2, Some(8), Some(a.clone())),
            batch(2, Some(9), Some(b.clone())),
            batch(3, None, None),
            batch(4, Some(10), None),
        ];
        assert!(b.mark_committed());
        assert!(queue.begin());
        assert_eq!(queue.ready.len(), 1);
        assert_eq!(queue.ready[0].channel, 4);
        queue.discard_ready();
        assert!(a.mark_committed());
        assert!(!queue.begin());
        assert_eq!(queue.ready.iter().map(|b| b.value).collect::<Vec<_>>(),
            [Some(7), Some(8), Some(9), None]);
    }

    #[test]
    fn discarded_fragments_reuse_capacity_only_on_their_own_channel() {
        let mut queue = DwmQueue::default();
        queue.channels.insert(2, Channel { submitted: true, ..Channel::default() });
        for n in 1..MAX_BATCHES {
            queue.ready.push(Batch {
                application: None,
                channel: 2, first: n == 1, value: Some(n as u64), sync: None, pins: Vec::new(),
            });
        }
        queue.discard_ready();
        assert!(!queue.channels[&2].submitted);
        assert!(queue.full(None));
        assert!(queue.full(Some(3)));
        assert!(!queue.full(Some(2)));
    }

    #[test]
    fn confirmation_does_not_revoke_later_drained_headers() {
        let mut queue = DwmQueue::default();
        let mut heads = Vec::new();
        for frame in 1..=3 {
            queue.ready.push(Batch {
                application: None,
                channel: frame as u32 + 1,
                first: true,
                value: Some(frame),
                sync: None,
                pins: Vec::new(),
            });
            heads.push(queue.retrieve(frame).unwrap());
        }
        let live = |base| crate::kernel32::memory::guest_io_accessible(base, 40, false);
        queue.confirm(1);
        assert!(!live(heads[0]));
        assert!(live(heads[1]));
        assert!(live(heads[2]));
        // Frame two was drained, then discarded. The next confirmation
        // returns both frames even after their channels were destroyed.
        queue.confirm(3);
        assert!(!live(heads[1]));
        assert!(!live(heads[2]));
        assert!(queue.retrieved.is_empty());
    }

    #[test]
    fn shared_pin_survives_copy_fault_close_drain_and_confirmation_until_reuse() {
        unsafe {
            let mut peer = null_mut();
            assert_eq!(NtDCompositionCreateConnection(0, null_mut(), &mut peer), 0);
            let mut channel = 0;
            assert_eq!(NtDCompositionCreateDwmChannel(&mut channel), 0);
            let mut h = null_mut();
            assert_eq!(NtDCompositionCreateSharedResourceHandle(MIL_RESOURCE_TYPE_VISUAL, &mut h), 0);
            let weak = Arc::downgrade(&resolve_shared_handle(h).unwrap());
            let mut system = 42;
            assert_eq!(
                NtDCompositionReferenceSharedResourceOnDwmChannel(channel, h, 0xc3, &mut system, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(system, 42);
            assert!(handles::close(h));
            assert!(weak.upgrade().is_some());
            assert_eq!(NtDCompositionSubmitDWMBatch(channel, 123, null_mut()), 0);
            {
                let mut session = defer_lock(&SESSION);
                let queue = &mut session.transport.dwm;
                queue.begin();
                assert_ne!(queue.retrieve(1).unwrap(), 0);
                assert!(weak.upgrade().is_some());
                queue.confirm(1);
                assert!(weak.upgrade().is_some());
            }
            assert_eq!(NtDCompositionSubmitDWMBatch(channel, 124, null_mut()), 0);
            assert!(weak.upgrade().is_none());
            assert!(handles::close(peer));
            assert!(!is_dwm_channel(channel));
        }
    }
}
