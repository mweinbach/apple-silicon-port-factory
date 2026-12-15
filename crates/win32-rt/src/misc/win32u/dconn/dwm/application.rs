//! Win11 26100.863 private interaction channel. The receiver is the guest
//! draining type 7 packets, not the local desktop HWND capture manager.
//! win32kbase 5b580, 62c20, 63691, 63c20, 15fdd0, 5c520, 61c80, fa41f;
//! dwmcore 26100.1000 ca160, c98c0, 251c50, 255920, 277f64, 21f6e0.
use super::{header, Batch, DCompSyncObject, ReadOnlyBatchView, MAX_BATCHES, MAX_CHANNELS, SESSION};
use crate::handles::{self, Event};
use crate::misc::win32u::batch132::{InteractionUpdate, WireResource};
use crate::ntdll::{STATUS_NO_MEMORY, STATUS_NOT_SUPPORTED};
use crate::thread::defer_lock;
use crate::types::{HANDLE, NTSTATUS};
use std::sync::Arc;

struct Notification {
    event: Arc<Event>,
    handle: usize,
}

impl Notification {
    fn new() -> Arc<Self> {
        // CEvent::Create at 5b211: unsignaled NotificationEvent.
        let event = Arc::new(Event::new(true, false, None));
        let flags = handles::event_flags(handles::EVENT_MODIFY_STATE);
        let handle = handles::insert_with_flags(event.clone(), flags);
        Arc::new(Self { event, handle: handle as usize })
    }
}

impl Drop for Notification {
    fn drop(&mut self) {
        handles::close_owned(self.handle as HANDLE, &*self.event);
    }
}

pub(super) struct Channel {
    explicit: bool,
    resource: Option<WireResource>,
    notification: Arc<Notification>,
}

pub(super) struct Packet {
    pub(super) batch_id: Option<u32>,
    notification: Arc<Notification>,
    data: Vec<u8>,
}

impl Packet {
    pub(super) fn event(&self) -> usize {
        self.notification.handle
    }

    pub(super) fn view(&self, channel: u32, next: usize) -> Option<ReadOnlyBatchView> {
        if self.batch_id.is_none() {
            return header(6, channel, next, 0, 0);
        }
        command_view(channel, next, &self.data)
    }
}

pub(super) fn system_description(next: usize) -> Option<ReadOnlyBatchView> {
    let data = encode(None, None, Some("System")).ok()?;
    command_view(1, next, &data)
}

fn command_view(channel: u32, next: usize, data: &[u8]) -> Option<ReadOnlyBatchView> {
    ReadOnlyBatchView::new(|base| {
            let mut bytes = vec![0; 40];
            bytes[..4].copy_from_slice(&7u32.to_le_bytes());
            bytes[4..8].copy_from_slice(&40u32.to_le_bytes());
            bytes[8..16].copy_from_slice(&next.to_le_bytes());
            bytes[16..20].copy_from_slice(&channel.to_le_bytes());
            bytes[20..24].copy_from_slice(&(data.len() as u32).to_le_bytes());
            bytes[24..32].copy_from_slice(&(base + 40).to_le_bytes());
            bytes.extend_from_slice(data);
            bytes
    })
}

fn words(data: &mut Vec<u8>, fields: &[u32]) {
    for field in fields {
        data.extend_from_slice(&field.to_le_bytes());
    }
}

fn encode(
    old: Option<WireResource>,
    update: Option<&InteractionUpdate>,
    description: Option<&str>,
) -> Result<Vec<u8>, NTSTATUS> {
    let mut data = Vec::new();
    data.try_reserve_exact(4096 - 40).map_err(|_| STATUS_NO_MEMORY)?;
    if let Some(name) = description {
        // PsGetProcessImageFileName returns the short ANSI image basename.
        if name.is_empty() || !name.is_ascii() || name.contains('\0') {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let len = name.len().min(15);
        let size = (len + 16) & !3;
        words(&mut data, &[size as u32, 0x2a, len as u32]);
        data.extend_from_slice(&name.as_bytes()[..len]);
        data.resize(size, 0);
    }
    if let Some(retired) = old.filter(|prev| update.is_none_or(|node| node.wire != *prev)) {
        words(&mut data, &[12, 0x26, retired.id]);
    }
    if let Some(node) = update {
        let id = node.wire.id;
        if old != Some(node.wire) {
            words(&mut data, &[16, 0x25, id, 0x57, 16, 0xae, id, std::process::id()]);
        }
        if data.len() + node.pointers.len() * 16 + node.manipulations.len() * 28 > 4096 - 40 {
            return Err(STATUS_NO_MEMORY);
        }
        for &pointer in node.pointers.iter().rev() {
            words(&mut data, &[16, 0xa9, id, pointer]);
        }
        for &(pointer, time) in node.manipulations.iter().rev() {
            words(&mut data, &[28, 0xa8, id, pointer, 0, time as u32, (time >> 32) as u32]);
        }
    }
    Ok(data)
}

// 5bfdc -> 5b580: the open precedes the first commit, even if that
// commit will wait on a synchronization object. Reserve a close as well.
pub(in crate::misc::win32u) fn open_application(
    channel: u32,
    publish: impl FnOnce(u64) -> bool,
) -> Result<(), NTSTATUS> {
    let mut session = defer_lock(&SESSION);
    let peer = session.connection.clone().filter(|_| session.connected());
    let id = peer.as_ref().map_or(0, |p| p.id);
    let Some(peer) = peer.filter(|p| !p.extended) else {
        return publish(id).then_some(()).ok_or(crate::ntdll::STATUS_ACCESS_VIOLATION);
    };
    let queue = &mut session.transport.dwm;
    if channel >= 0x10000 || queue.applications.len() >= MAX_CHANNELS || queue.used(None) + 2 > MAX_BATCHES {
        return Err(STATUS_NO_MEMORY);
    }
    queue.waiting.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
    queue.applications.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
    let notification = Notification::new();
    if !publish(id) {
        return Err(crate::ntdll::STATUS_ACCESS_VIOLATION);
    }
    queue.applications.insert(channel, Channel { explicit: false, resource: None, notification: notification.clone() });
    queue.waiting.push(Batch {
        channel, first: true, value: None, sync: None, pins: Vec::new(),
        application: Some(Packet { batch_id: None, notification, data: Vec::new() }),
    });
    peer.signal();
    Ok(())
}

// RESOURCES -> SESSION -> CHANNELS. Stage the complete fragment and its
// disconnect reservation before publishing the caller's batch ID. The
// closure never takes BATCH_STATE or runs a guest callback.
pub(in crate::misc::win32u) fn submit_application<T>(
    channel: u32,
    connection: u64,
    first: bool,
    update: Result<Option<InteractionUpdate>, NTSTATUS>,
    sync: Option<Arc<DCompSyncObject>>,
    commit: impl FnOnce(bool) -> Result<(u32, T, bool), NTSTATUS>,
) -> Result<(u32, T, bool), NTSTATUS> {
    let path = if first && matches!(update, Ok(Some(_))) {
        crate::try_loader().and_then(|loader| loader.module_path(None))
    } else {
        None
    };
    let mut session = defer_lock(&SESSION);
    let peer = session.connection.clone().filter(|c| c.id == connection && session.connected());
    let queue = &mut session.transport.dwm;
    let existing = queue.applications.get(&channel);
    let start = first && matches!(update, Ok(Some(_))) && existing.is_some();
    if !start && existing.is_none_or(|ch| !ch.explicit) {
        if update.is_ok_and(|node| node.is_some_and(|n| !n.pointers.is_empty() || !n.manipulations.is_empty())) {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let result = commit(false)?;
        if let Some(peer) = peer {
            peer.signal();
        }
        return Ok(result);
    }
    let peer = peer.ok_or(STATUS_NOT_SUPPORTED)?;
    let update = update?;
    if channel >= 0x10000 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let description = if start {
        let file = path.as_deref().and_then(|s| s.rsplit(['/', '\\']).next());
        Some(file.ok_or(STATUS_NOT_SUPPORTED)?)
    } else {
        None
    };
    let data = encode(existing.and_then(|ch| ch.resource), update.as_ref(), description)?;
    if data.is_empty() {
        return Err(STATUS_NOT_SUPPORTED);
    }
    if queue.full(None) {
        return Err(STATUS_NO_MEMORY);
    }
    let notification = existing.ok_or(STATUS_NOT_SUPPORTED)?.notification.clone();
    queue.waiting.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
    let result = commit(true)?;
    queue.applications.insert(channel, Channel {
        explicit: true,
        notification: notification.clone(),
        resource: update.map(|node| node.wire),
    });
    queue.waiting.push(Batch {
        channel,
        first: false,
        value: None,
        sync,
        pins: Vec::new(),
        application: Some(Packet { batch_id: Some(result.0), notification, data }),
    });
    peer.signal();
    Ok(result)
}

pub(in crate::misc::win32u) fn close_application(channel: u32) {
    let mut session = defer_lock(&SESSION);
    let queue = &mut session.transport.dwm;
    if let Some(ch) = queue.applications.remove(&channel) {
        queue.cancel_blocked(channel);
        queue.waiting.push(Batch {
            channel,
            first: false,
            value: None,
            sync: None,
            pins: Vec::new(),
            application: Some(Packet {
                batch_id: None,
                notification: ch.notification,
                data: Vec::new(),
            }),
        });
        if let Some(peer) = &session.connection {
            peer.signal();
        }
    }
}
