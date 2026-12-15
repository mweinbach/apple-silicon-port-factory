//! DirectComposition services shared with the runtime's local DComp and DWM.
//!
//! Wine 12.0-rc2 dlls/win32u/win32u.spec names these calls without types.
//! Native declarations follow System Informer's `phnt/include/ntuser.h`,
//! Windows SDK `<dcomp.h>` / `<dcomptypes.h>`, Microsoft Learn DirectComposition
//! documentation, and verified Windows 10/11 `win32kbase.sys` channel syscalls.

use crate::handles;
use crate::kernel32::guest::OutputBatch;
use crate::kernel32::{memory, process, time};
use crate::misc::dcomp::frames::{
    self, CompositionFrameStats, CompositionTargetId, CompositionTargetStats,
    COMPOSITION_STATS_MAX_TARGETS,
};
use crate::misc::{dcomp, dwmapi};
use crate::ntdll::{
    NtDelayExecution, NtWaitForMultipleObjects, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, STATUS_TIMEOUT, STATUS_UNSUCCESSFUL,
};
use crate::teb;
use crate::types::{BOOL, E_INVALIDARG, E_OUTOFMEMORY, HANDLE, NTSTATUS, S_OK};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};

const STATUS_GRAPHICS_PRESENT_OCCLUDED: NTSTATUS = 0xc01e_0006u32 as i32;
const STATUS_NOT_FOUND: NTSTATUS = 0xc000_0225u32 as i32;
const CHANNEL_SECTION_PAGE: usize = 0x1000;
const MAX_CHANNEL_SECTION_SIZE: usize = 64 * 1024 * 1024;
const MAX_DEFERRED_COMMITS: usize = 4096;

struct PendingCommit {
    batch_id: u32,
    explicit: bool,
    sync: Option<Arc<super::dconn::DCompSyncObject>>,
    capture: Option<super::cap171::PendingVisualCapture>,
}

struct ReadyCommit {
    channel: u32,
    event: Option<Arc<handles::Event>>,
    completions: Arc<ChannelCompletions>,
    capture: Option<super::cap171::PendingVisualCapture>,
}

struct LocalChannel {
    wire_slots: Option<super::batch132::WireSlots>,
    batch_id: u32,
    ready_batch_id: u32,
    batches: super::frame68::BatchHistory,
    completions: Arc<ChannelCompletions>,
    deferred: VecDeque<PendingCommit>,
    section: memory::GuestReservation,
    connection_id: u64,
    connection_ids: [u64; 2],
    shared_sections: HashMap<u32, Arc<dyn handles::KObject>>,
    capture: Option<super::cap171::PendingVisualCapture>,
    commit_completion_event: Option<Arc<handles::Event>>,
}

// Batch IDs are visible before we signal the waitable objects. Track that
// interval separately so a channel wait also orders the signal delivery.
#[derive(Default)]
struct ChannelCompletions {
    state: Mutex<CompletionState>,
    changed: Condvar,
}

#[derive(Default)]
struct CompletionState {
    pending: usize,
    finished: u64,
}

impl ChannelCompletions {
    fn begin(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).pending += 1;
    }

    fn finish(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.pending -= 1;
        state.finished = state.finished.wrapping_add(1);
        self.changed.notify_all();
    }

    fn wait(&self, all: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let start = state.finished;
        while state.pending != 0 && (all || state.finished == start) {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

static CHANNELS: LazyLock<Mutex<HashMap<u32, LocalChannel>>> = LazyLock::new(Default::default);
// Channel 1 belongs to the system. Application and DWM handles share
// a single namespace and must never alias a retired generation.
static NEXT_CHANNEL_ID: AtomicU32 = AtomicU32::new(2);

// Visuals and shared sections use the same resource IDs. Serialize changes
// across the two tables through copyout and rollback, including destruction.
pub(super) fn resource_transaction() -> impl std::ops::Deref<Target = ()> {
    static RESOURCES: Mutex<()> = Mutex::new(());
    crate::thread::defer_lock(&RESOURCES)
}

pub(super) struct ChannelBatchInfo {
    pub wire_slots: Option<super::batch132::WireSlots>,
    pub section: memory::GuestReservation,
    pub connection_id: u64,
    pub shared_section_ids: Vec<u32>,
}

pub(super) fn belongs_to_connection(channel: u32, connection: u64) -> bool {
    crate::thread::defer_lock(&CHANNELS)
        .get(&channel)
        .is_some_and(|state| state.connection_id == connection)
}

pub(super) fn channel_batch_info(channel: u32) -> Option<ChannelBatchInfo> {
    let channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    let state = channels.get(&channel)?;
    Some(ChannelBatchInfo {
        wire_slots: state.wire_slots.clone(),
        section: state.section,
        connection_id: state.connection_id,
        shared_section_ids: state.shared_sections.keys().copied().collect(),
    })
}

pub(super) fn set_wire_slots(channel: u32, slots: Option<super::batch132::WireSlots>) {
    if let Some(state) = crate::thread::defer_lock(&CHANNELS).get_mut(&channel) {
        state.wire_slots = slots;
    }
}

// Caller holds resource_transaction across visual lookup and publication.
pub(super) fn queue_capture(
    channel: u32,
    capture: super::cap171::PendingVisualCapture,
) -> NTSTATUS {
    let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    if channels.len() >= 4096 && channels.get(&channel).is_some_and(|s| s.capture.is_none())
        && channels.values().filter(|s| s.capture.is_some()).take(4096).count() == 4096
    {
        return crate::ntdll::STATUS_NO_MEMORY;
    }
    let Some(state) = channels.get_mut(&channel) else {
        return crate::ntdll::STATUS_ACCESS_DENIED;
    };
    let old = state.capture.replace(capture);
    drop(channels);
    drop(old);
    STATUS_SUCCESS
}

fn finish_commit(item: ReadyCommit) {
    if let Some(capture) = item.capture {
        capture.complete();
    }
    super::cross124::on_channel_commit(item.channel);
    if let Some(event) = item.event {
        event.set();
    }
    item.completions.finish();
}

pub(super) fn commit_channel(
    channel: u32,
    sync: Option<Arc<super::dconn::DCompSyncObject>>,
    publish: impl FnOnce(u32) -> bool,
) -> Result<u32, NTSTATUS> {
    let _resources = resource_transaction();
    let (connection, first, eligible) = {
        let channels = crate::thread::defer_lock(&CHANNELS);
        let state = channels.get(&channel).ok_or(STATUS_INVALID_HANDLE)?;
        (state.connection_id, state.batch_id == 0,
            state.wire_slots.is_some() && state.shared_sections.is_empty() && state.capture.is_none()
                && state.connection_ids == [0, 0])
    };
    let update = super::batch132::interaction_update(channel, eligible);
    if update.is_err() && super::batch132::has_pending_captures(channel) {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let sync = sync.filter(|s| !s.committed());
    let (batch, immediate, delivered) = super::dconn::submit_application(
        channel, connection, first, update, sync.clone(), |explicit| {
        let mut channels = crate::thread::defer_lock(&CHANNELS);
        // Reserve before registering the channel or moving a pending
        // capture. A permanently uncommitted group must not grow forever.
        let state = channels.get(&channel).ok_or(STATUS_INVALID_HANDLE)?;
        if (sync.is_some() || !state.deferred.is_empty())
            && channels.values().map(|c| c.deferred.len()).sum::<usize>() >= MAX_DEFERRED_COMMITS
        {
            return Err(STATUS_NO_MEMORY);
        }
        let state = channels.get_mut(&channel).ok_or(STATUS_INVALID_HANDLE)?;
        if sync.is_some() || !state.deferred.is_empty() {
            state.deferred.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
        }
        let next = state.batch_id.wrapping_add(1).max(1);
        // Guest output storage may have retired since the initial probe.
        // Do not register with a group or consume work until copyout succeeds.
        if !publish(next) {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        state.batch_id = next;
        state.completions.begin();
        let capture = state.capture.take();
        if sync.is_some() || !state.deferred.is_empty() {
            state.deferred.push_back(PendingCommit {
                explicit,
                batch_id: state.batch_id,
                sync,
                capture,
            });
            Ok((state.batch_id, None, explicit))
        } else {
            if !explicit {
                state.ready_batch_id = state.batch_id;
                state.batches.enqueue();
            }
            Ok((
                state.batch_id,
                Some(ReadyCommit {
                    channel,
                    event: state.commit_completion_event.clone(),
                    completions: state.completions.clone(),
                    capture,
                }),
                explicit,
            ))
        }
    })?;
    if delivered {
        super::batch132::take_captures(channel);
    }
    if let Some(ready) = immediate {
        finish_commit(ready);
    }
    Ok(batch)
}

type Group = *const super::dconn::DCompSyncObject;
pub(super) type BlockedGroups = std::collections::HashSet<Group>;

// SESSION pins the wire queues, CHANNELS pins the application queues.
// An edge A -> B means a channel cannot deliver group B before group A.
// Propagate each blocked group once, including cycles and groups whose
// other members occur on the device path rather than the wire.
pub(super) fn blocked_groups<'a>(
    historical: impl Iterator<Item = (u32, &'a Arc<super::dconn::DCompSyncObject>)>,
) -> BlockedGroups {
    let channels = crate::thread::defer_lock(&CHANNELS);
    let applications = channels.iter().flat_map(|(&id, ch)| {
        ch.deferred.iter().filter_map(move |p| p.sync.as_ref().map(|s| (id, s)))
    });
    let mut tail = HashMap::new();
    let mut successors = HashMap::<Group, Vec<Group>>::new();
    let mut blocked = BlockedGroups::new();
    let mut work = Vec::new();
    let group = |(id, s): (u32, &Arc<super::dconn::DCompSyncObject>)| {
        (id, Arc::as_ptr(s), s.committed())
    };
    for (id, key, committed) in historical.map(group).chain(applications.map(group)) {
        if !committed && blocked.insert(key) {
            work.push(key);
        }
        if let Some(prev) = tail.insert(id, key) {
            successors.entry(prev).or_default().push(key);
        }
    }
    while let Some(key) = work.pop() {
        if let Some(next) = successors.get(&key) {
            work.extend(next.iter().copied().filter(|s| blocked.insert(*s)));
        }
    }
    blocked
}

// Caller holds RESOURCES. Reconsider all channels, since the group which
// became deliverable need not be the one which just committed.
pub(super) fn release_deferred_channels() {
    let blocked = super::dconn::blocked_groups();
    let ready = {
        let mut channels = crate::thread::defer_lock(&CHANNELS);
        let mut ready = Vec::new();
        for (&channel, state) in channels.iter_mut() {
            while state
                .deferred
                .front()
                .is_some_and(|pending| pending.sync.as_ref().is_none_or(|s| !blocked.contains(&Arc::as_ptr(s))))
            {
                let pending = state.deferred.pop_front().unwrap();
                if !pending.explicit {
                    state.ready_batch_id = pending.batch_id;
                    state.batches.enqueue();
                }
                ready.push(ReadyCommit {
                    channel,
                    event: state.commit_completion_event.clone(),
                    completions: state.completions.clone(),
                    capture: pending.capture,
                });
            }
        }
        ready
    };
    for item in ready {
        finish_commit(item);
    }
}

/// win32kbase 26100.863, RVAs 5e200, 5ded8 and 5e974. EDX selects one
/// completion or a drain. The 17763 DComp caller passes the same bit in R8D.
/// An idle channel does not wait for a future batch or consume a user event.
pub unsafe extern "win64" fn NtDCompositionWaitForChannel(channel: u32, all: BOOL) -> NTSTATUS {
    if super::dconn::is_dwm_channel(channel) {
        return STATUS_INVALID_PARAMETER;
    }
    let completions = {
        let channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = channels.get(&channel) else { return STATUS_ACCESS_DENIED };
        state.completions.clone()
    };
    completions.wait(all != 0);
    STATUS_SUCCESS
}

pub(super) fn channel_batch_id(channel: u32) -> Option<u32> {
    CHANNELS.lock().unwrap_or_else(|e| e.into_inner()).get(&channel).map(|c| c.batch_id)
}

pub(super) fn channel_frame_id(channel: u32, batch_id: u32) -> Option<u64> {
    let channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    Some(channels.get(&channel)?.batches.lookup(batch_id))
}

pub(super) fn confirmed_batch_frame(channel: u32, batch_id: u32) -> Option<u64> {
    let channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    channels.get(&channel)?.batches.confirmed(batch_id)
}

pub(super) fn has_pending_batches(connection: u64) -> bool {
    crate::thread::defer_lock(&CHANNELS)
        .values()
        .any(|channel| channel.connection_id == connection && channel.batches.has_pending())
}

pub(super) fn confirm_explicit(channel: u32, batch_id: u32, frame_id: u64) {
    if let Some(state) = crate::thread::defer_lock(&CHANNELS).get_mut(&channel) {
        state.batches.enqueue();
        state.batches.confirm(batch_id, frame_id);
    }
}

pub(super) fn has_deferred_work(connection: u64) -> bool {
    crate::thread::defer_lock(&CHANNELS).values().any(|channel| {
        channel.connection_id == connection && !channel.deferred.is_empty()
    })
}

// The local compositor has one process-wide frame timeline. Drain only
// previously submitted batches, without re-signalling channel events.
pub(crate) fn confirm_channel_batches(frame_id: u64) {
    let mut channels = crate::thread::defer_lock(&CHANNELS);
    for ch in channels.values_mut() {
        ch.batches.confirm(ch.ready_batch_id, frame_id);
    }
}

pub(super) fn release_channel_resources(channel: u32) -> Result<bool, NTSTATUS> {
    let _resources = resource_transaction();
    let sections = {
        let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
        let state = channels.get_mut(&channel).ok_or(STATUS_INVALID_HANDLE)?;
        if let Some(table) = &mut state.wire_slots {
            table.release_all();
        }
        std::mem::take(&mut state.shared_sections)
    };
    // User section handles retain their own references. Drop only channel ownership.
    drop(sections);
    Ok(super::batch132::release_all_channel_resources(channel))
}

pub(super) fn check_channel_resource_slot(channel: u32, resource_id: u32) -> Result<(), NTSTATUS> {
    if super::batch132::has_channel_resource(channel, resource_id) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if channel == 0 {
        return Err(STATUS_INVALID_HANDLE);
    }
    let channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = channels.get(&channel) else {
        return Err(STATUS_INVALID_HANDLE);
    };
    if state.shared_sections.contains_key(&resource_id) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(())
}

pub(super) fn bind_channel_shared_section(
    channel: u32,
    resource_id: u32,
    section: Arc<dyn handles::KObject>,
) -> Result<(), NTSTATUS> {
    if super::batch132::has_channel_resource(channel, resource_id) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if channel == 0 {
        return Err(STATUS_INVALID_HANDLE);
    }
    let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = channels.get_mut(&channel) else {
        return Err(STATUS_INVALID_HANDLE);
    };
    if state.shared_sections.contains_key(&resource_id) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    state.shared_sections.insert(resource_id, section);
    Ok(())
}

pub(super) fn unbind_channel_shared_section(channel: u32, resource_id: u32) {
    if channel == 0 {
        return;
    }
    if let Some(state) = CHANNELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&channel)
    {
        state.shared_sections.remove(&resource_id);
    }
}

pub(super) fn set_channel_commit_completion_event(
    channel: u32,
    event_handle: HANDLE,
) -> Result<Option<Arc<handles::Event>>, NTSTATUS> {
    if channel == 0 {
        return Err(STATUS_INVALID_HANDLE);
    }
    let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = channels.get_mut(&channel) else {
        return Err(STATUS_INVALID_HANDLE);
    };
    if event_handle.is_null() {
        state.commit_completion_event = None;
        return Ok(None);
    }
    let Some(ev) = handles::get_as::<handles::Event>(event_handle) else {
        return Err(if handles::get(event_handle).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        });
    };
    state.commit_completion_event = Some(Arc::clone(&ev));
    Ok(state.deferred.is_empty().then_some(ev))
}

pub(super) fn alloc_channel_id() -> Option<u32> {
    NEXT_CHANNEL_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .ok()
}

unsafe fn read_guest_u64(ptr: *const u64) -> Result<u64, NTSTATUS> {
    if !memory::guest_io_accessible(ptr as usize, 8, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut buf = [0u8; 8];
    memory::read_guest_io_bytes(ptr.cast(), &mut buf).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    Ok(u64::from_le_bytes(buf))
}

unsafe fn write_guest_bytes(ptr: *mut u8, bytes: &[u8]) -> Result<(), NTSTATUS> {
    if !memory::guest_io_accessible(ptr as usize, bytes.len(), true) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    memory::write_guest_io_bytes(ptr, bytes).map_err(|_| STATUS_ACCESS_VIOLATION)
}

fn writable(out: *mut HANDLE) -> bool {
    memory::guest_io_accessible(out as usize, std::mem::size_of::<HANDLE>(), true)
}

// A handle becomes the caller's responsibility only after successful copyout.
unsafe fn publish(handle: HANDLE, out: *mut HANDLE) -> NTSTATUS {
    if !writable(out)
        || memory::write_guest_io_bytes(out.cast(), &(handle as usize).to_le_bytes()).is_err()
    {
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
    let Some(obj) = handles::get(resource) else {
        return STATUS_INVALID_HANDLE;
    };
    if !obj.as_any().is::<dcomp::CompositionSurfaceHandle>() && !super::share286::can_duplicate(&*obj) {
        return STATUS_OBJECT_TYPE_MISMATCH;
    }
    publish(handles::insert(obj), target)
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

/// Guest-local DirectComposition channel creation (`win32kbase!NtDCompositionCreateChannel`).
///
/// Allocates a real guest RW batch section via `VirtualAlloc`, registers a
/// process-local channel handle, and returns the handle, page-aligned section
/// size, and mapped base address without mutating caller `LastError`.
pub unsafe extern "win64" fn NtDCompositionCreateChannel(
    channel_handle: *mut HANDLE,
    section_size: *mut usize,
    section_base_map_in_process: *mut *mut c_void,
) -> NTSTATUS {
    let Some(outputs) = OutputBatch::capture([
        (channel_handle as usize, 8),
        (section_size as usize, 8),
        (section_base_map_in_process as usize, 8),
    ]) else {
        return STATUS_ACCESS_VIOLATION;
    };

    let mut size_buf = [0u8; std::mem::size_of::<usize>()];
    if memory::read_guest_io_bytes(section_size.cast(), &mut size_buf).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let requested = usize::from_le_bytes(size_buf);
    if requested == 0 || requested > MAX_CHANNEL_SECTION_SIZE {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(aligned) = requested
        .checked_add(CHANNEL_SECTION_PAGE - 1)
        .map(|v| v & !(CHANNEL_SECTION_PAGE - 1))
    else {
        return STATUS_INVALID_PARAMETER;
    };

    let Ok(section) = memory::reserve_guest_owned(aligned) else {
        return STATUS_NO_MEMORY;
    };
    if section.commit(0, aligned).is_err() {
        let _ = memory::release_guest_owned(section);
        return STATUS_NO_MEMORY;
    }

    let _resources = resource_transaction();
    let Some(id) = alloc_channel_id() else {
        let err = teb::last_error();
        let _ = memory::release_guest_owned(section);
        teb::set_last_error(err);
        return STATUS_NO_MEMORY;
    };
    let opened = super::dconn::open_application(id, |connection_id| {
        let mut channels = crate::thread::defer_lock(&CHANNELS);
        if !outputs.publish([
            &(id as usize).to_le_bytes(),
            &aligned.to_le_bytes(),
            &section.base().to_le_bytes(),
        ]) {
            return false;
        }
        channels.insert(
            id,
            LocalChannel {
                wire_slots: Some(Default::default()),
                batch_id: 0,
                ready_batch_id: 0,
                batches: Default::default(),
                completions: Arc::default(),
                deferred: VecDeque::new(),
                section,
                connection_id,
                connection_ids: [0, 0],
                shared_sections: HashMap::new(),
                capture: None,
                commit_completion_event: None,
            },
        );
        true
    });
    if let Err(status) = opened {
        let err = teb::last_error();
        let _ = memory::release_guest_owned(section);
        teb::set_last_error(err);
        return status;
    }

    STATUS_SUCCESS
}

/// Destroys a guest-local DirectComposition channel and releases its mapped
/// batch section without mutating caller `LastError`.
pub unsafe extern "win64" fn NtDCompositionDestroyChannel(channel: HANDLE) -> NTSTATUS {
    let raw = channel as usize;
    if raw == 0 || raw > u32::MAX as usize {
        return STATUS_INVALID_HANDLE;
    }
    let id = raw as u32;
    let _resources = resource_transaction();
    if super::dconn::destroy_dwm_channel(id) {
        release_deferred_channels();
        return STATUS_SUCCESS;
    }
    super::dconn::close_application(id);
    let removed = crate::thread::defer_lock(&CHANNELS).remove(&id);
    let Some(state) = removed else {
        return STATUS_INVALID_HANDLE;
    };
    super::tgl110::retire_channel(id);
    super::cross124::retire_channel(id);
    super::batch132::retire_channel(id);
    super::capture668::shutdown();
    if !state.deferred.is_empty() {
        release_deferred_channels();
    }
    for pending in state.deferred {
        if let Some(capture) = pending.capture {
            capture.cancel();
        }
        state.completions.finish();
    }
    if let Some(capture) = state.capture {
        capture.cancel();
    }
    let saved_err = teb::last_error();
    let _ = memory::release_guest_owned(state.section);
    teb::set_last_error(saved_err);
    STATUS_SUCCESS
}

/// Updates one of two 64-bit connection-ID slots on an active local channel.
///
/// Binary-verified contract (`phnt/include/ntuser.h`): `alternate_connection`
/// selects slot 0 (`0`) or slot 1 (nonzero); setting a nonzero ID while the
/// selected slot is already nonzero is rejected, while writing `0` clears it.
pub unsafe extern "win64" fn NtDCompositionSetChannelConnectionId(
    channel: u32,
    alternate_connection: BOOL,
    connection_id: u64,
) -> NTSTATUS {
    if channel == 0 {
        return STATUS_INVALID_HANDLE;
    }
    if super::dconn::is_dwm_channel(channel) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = channels.get_mut(&channel) else {
        return STATUS_INVALID_HANDLE;
    };
    let slot = usize::from(alternate_connection != 0);
    if connection_id != 0 && state.connection_ids[slot] != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    state.connection_ids[slot] = connection_id;
    STATUS_SUCCESS
}

/// Queries the latest guest-local committed `COMPOSITION_FRAME_ID` for the
/// requested `COMPOSITION_FRAME_ID_TYPE` (`Created=0`, `Confirmed=1`,
/// `Completed=2`).
pub unsafe extern "win64" fn NtDCompositionGetFrameId(
    frame_id_type: i32,
    frame_id: *mut u64,
) -> NTSTATUS {
    let Some(id) = frames::latest_frame_id(frame_id_type) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !memory::guest_io_accessible(frame_id as usize, 8, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    if dwmapi::composition_clock().is_none() {
        return STATUS_GRAPHICS_PRESENT_OCCLUDED;
    }
    match write_guest_bytes(frame_id.cast(), &id.to_le_bytes()) {
        Ok(()) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

/// 26100.863 fd630: 40-byte statistics and optional 20-byte
/// COMPOSITION_CAPABILITY_INFO from the same frame.
pub unsafe extern "win64" fn NtDCompositionGetFrameStatistics(
    statistics: *mut dcomp::DCOMPOSITION_FRAME_STATISTICS,
    additional_statistics: *mut u8,
) -> NTSTATUS {
    if statistics.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(stats) = OutputBatch::capture([(statistics as usize, 40)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let ok = if additional_statistics.is_null() {
        stats.publish([&frames::kernel_frame_statistics().0])
    } else {
        let Some(pair) = OutputBatch::capture_after(
            Some(stats),
            [(statistics as usize, 40), (additional_statistics as usize, 20)],
        ) else {
            return STATUS_ACCESS_VIOLATION;
        };
        let (timing, capabilities) = frames::kernel_frame_statistics();
        pair.publish([&timing, &capabilities])
    };
    if ok {
        STATUS_SUCCESS
    } else {
        STATUS_ACCESS_VIOLATION
    }
}

/// Queries recorded guest frame timing and associated `COMPOSITION_TARGET_ID`
/// entries for a committed `COMPOSITION_FRAME_ID`.
pub unsafe extern "win64" fn NtDCompositionGetStatistics(
    frame_id: *const u64,
    frame_stats: *mut CompositionFrameStats,
    target_id_count: u32,
    target_ids: *mut CompositionTargetId,
    actual_target_id_count: *mut u32,
) -> NTSTATUS {
    if target_id_count > COMPOSITION_STATS_MAX_TARGETS {
        return STATUS_INVALID_PARAMETER;
    }
    if target_id_count != 0 && target_ids.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let fid = match read_guest_u64(frame_id) {
        Ok(v) => v,
        Err(status) => return status,
    };
    if !memory::guest_io_accessible(
        frame_stats as usize,
        std::mem::size_of::<CompositionFrameStats>(),
        true,
    ) {
        return STATUS_ACCESS_VIOLATION;
    }
    if target_id_count != 0 {
        let Some(total_bytes) =
            (target_id_count as usize).checked_mul(std::mem::size_of::<CompositionTargetId>())
        else {
            return STATUS_INVALID_PARAMETER;
        };
        if !memory::guest_io_accessible(target_ids as usize, total_bytes, true) {
            return STATUS_ACCESS_VIOLATION;
        }
    }
    if !actual_target_id_count.is_null()
        && !memory::guest_io_accessible(actual_target_id_count as usize, 4, true)
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if dwmapi::composition_clock().is_none() {
        return STATUS_GRAPHICS_PRESENT_OCCLUDED;
    }

    let Some((stats, targets)) = frames::query_statistics(fid) else {
        return STATUS_NOT_FOUND;
    };

    if write_guest_bytes(frame_stats.cast(), &stats.to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let copy_count = (target_id_count as usize).min(targets.len());
    for (i, tid) in targets.iter().take(copy_count).enumerate() {
        let dst = (target_ids as *mut u8).add(i * std::mem::size_of::<CompositionTargetId>());
        if write_guest_bytes(dst, &tid.to_le_bytes()).is_err() {
            return STATUS_ACCESS_VIOLATION;
        }
    }
    if !actual_target_id_count.is_null()
        && write_guest_bytes(
            actual_target_id_count.cast(),
            &(targets.len() as u32).to_le_bytes(),
        )
        .is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

/// Queries per-target statistics (`COMPOSITION_TARGET_STATS`, 72 bytes) for a
/// recorded guest composition frame and target identifier.
pub unsafe extern "win64" fn NtDCompositionGetTargetStatistics(
    frame_id: *const u64,
    target_id: *const CompositionTargetId,
    target_statistics: *mut CompositionTargetStats,
) -> NTSTATUS {
    let fid = match read_guest_u64(frame_id) {
        Ok(v) => v,
        Err(status) => return status,
    };
    if !memory::guest_io_accessible(
        target_id as usize,
        std::mem::size_of::<CompositionTargetId>(),
        false,
    ) {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut tid_buf = [0u8; 28];
    if memory::read_guest_io_bytes(target_id.cast(), &mut tid_buf).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let tid = CompositionTargetId::from_le_bytes(&tid_buf);
    if !memory::guest_io_accessible(
        target_statistics as usize,
        std::mem::size_of::<CompositionTargetStats>(),
        true,
    ) {
        return STATUS_ACCESS_VIOLATION;
    }
    if dwmapi::composition_clock().is_none() {
        return STATUS_GRAPHICS_PRESENT_OCCLUDED;
    }

    let Some(stats) = frames::query_target_statistics(fid, tid) else {
        return STATUS_NOT_FOUND;
    };
    match write_guest_bytes(target_statistics.cast(), &stats.to_le_bytes()) {
        Ok(()) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CreateEventW, SetEvent};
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

    #[test]
    fn channel_wait_orders_completion_delivery_and_pins_only_the_requested_channel() {
        unsafe {
            let (mut ch, mut size, mut base) = (null_mut(), 4096, null_mut());
            assert_eq!(NtDCompositionCreateChannel(&mut ch, &mut size, &mut base), STATUS_SUCCESS);
            let id = ch as usize as u32;
            let progress = CHANNELS.lock().unwrap()[&id].completions.clone();
            progress.begin();
            progress.begin();
            let (tx, rx) = std::sync::mpsc::channel();
            let waiter = std::thread::spawn(move || {
                tx.send(NtDCompositionWaitForChannel(id, 1)).unwrap();
            });
            progress.finish();
            assert!(rx.recv_timeout(std::time::Duration::from_millis(20)).is_err());
            progress.finish();
            assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap(), STATUS_SUCCESS);
            waiter.join().unwrap();
            assert_eq!(NtDCompositionWaitForChannel(id, 0), STATUS_SUCCESS);
            assert_eq!(NtDCompositionDestroyChannel(ch), STATUS_SUCCESS);
            assert_eq!(NtDCompositionWaitForChannel(id, 1), STATUS_ACCESS_DENIED);
        }
    }

    #[test]
    fn deferred_app_commits_hold_completion_and_batch_confirmation_until_explicit_sync_commit() {
        use crate::kernel32::threads::{CloseHandle, ResetEvent, WaitForSingleObject};
        use super::super::dconn::{
            NtDCompositionCommitSynchronizationObject, NtDCompositionCreateSynchronizationObject,
            NtDCompositionSetChannelCommitCompletionEvent,
        };
        const WAIT_OBJECT_0: u32 = 0;
        const WAIT_TIMEOUT: u32 = 0x102;

        unsafe {
            let (mut ch, mut size, mut base) = (null_mut(), 4096, null_mut());
            assert_eq!(NtDCompositionCreateChannel(&mut ch, &mut size, &mut base), STATUS_SUCCESS);
            let cid = ch as usize as u32;
            let ev = CreateEventW(null_mut(), 1, 0, null());
            assert!(!ev.is_null());

            let (mut sync_a, mut sync_b) = (null_mut(), null_mut());
            assert_eq!(NtDCompositionCreateSynchronizationObject(&mut sync_a), STATUS_SUCCESS);
            assert_eq!(NtDCompositionCreateSynchronizationObject(&mut sync_b), STATUS_SUCCESS);
            let obj_a = handles::get_as::<super::super::dconn::DCompSyncObject>(sync_a).unwrap();
            let obj_b = handles::get_as::<super::super::dconn::DCompSyncObject>(sync_b).unwrap();

            // Batch 1 commits immediately; batch 2 defers behind sync_a; batch 3 queues behind batch 2.
            assert_eq!(commit_channel(cid, Some(obj_a.clone()), |_| false), Err(STATUS_ACCESS_VIOLATION));
            assert_eq!(channel_batch_id(cid), Some(0));
            assert_eq!(NtDCompositionWaitForChannel(cid, 1), STATUS_SUCCESS);
            assert_eq!(commit_channel(cid, None, |_| true), Ok(1));
            assert_eq!(commit_channel(cid, Some(obj_a.clone()), |_| true), Ok(2));
            assert_eq!(commit_channel(cid, Some(obj_b.clone()), |_| true), Ok(3));
            assert!(!obj_a.committed());
            assert!(!obj_b.committed());

            // flags != 0 does not prematurely signal while deferred batches remain pending.
            assert_eq!(NtDCompositionSetChannelCommitCompletionEvent(cid, ev, 1), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            // Confirming a frame confirms only ready batch 1, not deferred batches 2 or 3.
            confirm_channel_batches(101);
            assert_eq!(confirmed_batch_frame(cid, 1), Some(101));
            assert_eq!(confirmed_batch_frame(cid, 2), None);
            assert_eq!(confirmed_batch_frame(cid, 3), None);

            // Committing sync_b before sync_a leaves FIFO channel blocked behind batch 2.
            assert_eq!(NtDCompositionCommitSynchronizationObject(sync_b), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            assert_eq!(confirmed_batch_frame(cid, 2), None);

            let (tx, rx) = std::sync::mpsc::channel();
            let waiter = std::thread::spawn(move || {
                tx.send(NtDCompositionWaitForChannel(cid, 1)).unwrap();
            });
            assert!(rx.recv_timeout(std::time::Duration::from_millis(20)).is_err());

            // Explicit commit of sync_a releases batches 2 and 3 in FIFO order.
            assert_eq!(NtDCompositionCommitSynchronizationObject(sync_a), STATUS_SUCCESS);
            assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap(), STATUS_SUCCESS);
            waiter.join().unwrap();
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_ne!(ResetEvent(ev), 0);

            confirm_channel_batches(102);
            assert_eq!(confirmed_batch_frame(cid, 2), Some(102));
            assert_eq!(confirmed_batch_frame(cid, 3), Some(102));

            // Destroying a channel with a deferred commit unblocks WaitForChannel without
            // committing the sync object or signaling the commit-completion event.
            let mut sync_c = null_mut();
            assert_eq!(NtDCompositionCreateSynchronizationObject(&mut sync_c), STATUS_SUCCESS);
            let obj_c = handles::get_as::<super::super::dconn::DCompSyncObject>(sync_c).unwrap();
            assert_eq!(commit_channel(cid, Some(obj_c.clone()), |_| true), Ok(4));
            for _ in 1..MAX_DEFERRED_COMMITS {
                commit_channel(cid, None, |_| true).unwrap();
            }
            let latest = channel_batch_id(cid);
            assert_eq!(commit_channel(cid, None, |_| panic!("published a rejected batch")), Err(STATUS_NO_MEMORY));
            assert_eq!(channel_batch_id(cid), latest);
            let completions = CHANNELS.lock().unwrap()[&cid].completions.clone();
            let (tx2, rx2) = std::sync::mpsc::channel();
            let waiter2 = std::thread::spawn(move || {
                completions.wait(true);
                tx2.send(()).unwrap();
            });
            assert!(rx2.recv_timeout(std::time::Duration::from_millis(20)).is_err());
            assert_eq!(NtDCompositionDestroyChannel(ch), STATUS_SUCCESS);
            rx2.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
            waiter2.join().unwrap();
            assert!(!obj_c.committed());
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            assert_eq!(NtDCompositionCommitSynchronizationObject(sync_c), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            assert_ne!(CloseHandle(sync_a), 0);
            assert_ne!(CloseHandle(sync_b), 0);
            assert_ne!(CloseHandle(sync_c), 0);
            assert_ne!(CloseHandle(ev), 0);
        }
    }

    #[test]
    fn local_channel_lifecycle_maps_rw_section_and_manages_connection_slots() {
        unsafe {
            let mut h_guard = [0xaau8; 10];
            let mut sz_guard = [0xbbu8; 10];
            let mut map_guard = [0xccu8; 10];
            let h_out = h_guard.as_mut_ptr().add(1).cast::<HANDLE>();
            let sz_inout = sz_guard.as_mut_ptr().add(1).cast::<usize>();
            let map_out = map_guard.as_mut_ptr().add(1).cast::<*mut c_void>();

            teb::set_last_error(0x3141);

            // Reject invalid sizes and null pointers without mutating outputs.
            sz_inout.write_unaligned(0);
            assert_eq!(
                NtDCompositionCreateChannel(h_out, sz_inout, map_out),
                STATUS_INVALID_PARAMETER
            );
            sz_inout.write_unaligned(MAX_CHANNEL_SECTION_SIZE + 1);
            assert_eq!(
                NtDCompositionCreateChannel(h_out, sz_inout, map_out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionCreateChannel(null_mut(), sz_inout, map_out),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionCreateChannel(h_out, null_mut(), map_out),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionCreateChannel(h_out, sz_inout, null_mut()),
                STATUS_ACCESS_VIOLATION
            );

            // Create a channel with non-page-multiple size; verify page alignment and real RW memory.
            sz_inout.write_unaligned(0x1234);
            assert_eq!(
                NtDCompositionCreateChannel(h_out, sz_inout, map_out),
                STATUS_SUCCESS
            );
            let ch = h_out.read_unaligned();
            let actual_size = sz_inout.read_unaligned();
            let mapped = map_out.read_unaligned();
            assert!(!ch.is_null());
            assert_eq!(actual_size, 0x2000);
            assert!(!mapped.is_null());
            assert_eq!((h_guard[0], h_guard[9]), (0xaa, 0xaa));
            assert_eq!((sz_guard[0], sz_guard[9]), (0xbb, 0xbb));
            assert_eq!((map_guard[0], map_guard[9]), (0xcc, 0xcc));

            // Mapped batch section must be readable and writable across its full size.
            let slice = std::slice::from_raw_parts_mut(mapped.cast::<u8>(), actual_size);
            slice[0] = 0x5a;
            slice[actual_size - 1] = 0xa5;
            assert_eq!(slice[0], 0x5a);
            assert_eq!(slice[actual_size - 1], 0xa5);

            // Connection ID slot state machine (slot 0 and alternate slot 1).
            let cid = ch as u32;
            assert_eq!(
                NtDCompositionSetChannelConnectionId(cid, 0, 0x1122_3344_5566_7788),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionSetChannelConnectionId(cid, 0, 0x99aa_bbcc_ddee_ff00),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionSetChannelConnectionId(cid, 1, 0xfeed_face_cafe_beef),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionSetChannelConnectionId(cid, 1, 0x1),
                STATUS_INVALID_PARAMETER
            );
            {
                let channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(
                    channels.get(&cid).unwrap().connection_ids,
                    [0x1122_3344_5566_7788, 0xfeed_face_cafe_beef]
                );
            }
            // Clearing slot 0 to 0 allows assigning a new nonzero ID.
            assert_eq!(NtDCompositionSetChannelConnectionId(cid, 0, 0), STATUS_SUCCESS);
            assert_eq!(
                NtDCompositionSetChannelConnectionId(cid, 0, 0x42),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionSetChannelConnectionId(0, 0, 1),
                STATUS_INVALID_HANDLE
            );

            // Destroy channel and verify reuse / double-destroy fail cleanly.
            assert_eq!(NtDCompositionDestroyChannel(ch), STATUS_SUCCESS);
            assert_eq!(NtDCompositionDestroyChannel(ch), STATUS_INVALID_HANDLE);
            assert_eq!(
                NtDCompositionDestroyChannel(null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionSetChannelConnectionId(cid, 0, 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(teb::last_error(), 0x3141);
        }
    }

    #[test]
    fn frame_id_and_statistics_syscalls_reflect_real_dcomp_commits() {
        unsafe {
            let mut dev: *mut c_void = null_mut();
            assert_eq!(
                dcomp::DCompositionCreateDevice(
                    null_mut(),
                    &dcomp::IID_IDCompositionDevice,
                    &mut dev
                ),
                S_OK
            );
            assert!(!dev.is_null());

            let vtbl = *(dev as *const *const usize);
            let dev_commit: unsafe extern "win64" fn(*mut c_void) -> crate::types::HRESULT =
                std::mem::transmute_copy(&*vtbl.add(3));
            let dev_create_target: unsafe extern "win64" fn(
                *mut c_void,
                crate::types::HWND,
                BOOL,
                *mut *mut c_void,
            ) -> crate::types::HRESULT = std::mem::transmute_copy(&*vtbl.add(6));
            let dev_release: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute_copy(&*vtbl.add(2));

            let hwnd = 0x7710usize as crate::types::HWND;
            let mut target: *mut c_void = null_mut();
            assert_eq!(dev_create_target(dev, hwnd, 1, &mut target), S_OK);
            assert!(!target.is_null());
            assert_eq!(dev_commit(dev), S_OK);

            teb::set_last_error(0x2718);

            // NtDCompositionGetFrameId with unaligned output and invalid types.
            let mut fid_guard = [0xeeu8; 10];
            let fid_out = fid_guard.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(
                NtDCompositionGetFrameId(frames::COMPOSITION_FRAME_ID_CREATED, fid_out),
                STATUS_SUCCESS
            );
            let f1 = fid_out.read_unaligned();
            assert!(f1 > 0);
            assert_eq!((fid_guard[0], fid_guard[9]), (0xee, 0xee));
            assert_eq!(
                NtDCompositionGetFrameId(frames::COMPOSITION_FRAME_ID_COMPLETED, fid_out),
                STATUS_SUCCESS
            );
            assert_eq!(fid_out.read_unaligned(), f1);
            assert_eq!(NtDCompositionGetFrameId(99, fid_out), STATUS_INVALID_PARAMETER);
            assert_eq!(
                NtDCompositionGetFrameId(frames::COMPOSITION_FRAME_ID_CREATED, null_mut()),
                STATUS_ACCESS_VIOLATION
            );

            // NtDCompositionGetFrameStatistics (40-byte DCOMPOSITION_FRAME_STATISTICS).
            let mut fstat_guard = [0xddu8; 42];
            let fstat_out = fstat_guard
                .as_mut_ptr()
                .add(1)
                .cast::<dcomp::DCOMPOSITION_FRAME_STATISTICS>();
            assert_eq!(
                NtDCompositionGetFrameStatistics(fstat_out, null_mut()),
                STATUS_SUCCESS
            );
            let fstat = fstat_out.read_unaligned();
            assert!(fstat.last_frame_time > 0);
            assert!(fstat.time_frequency > 0);
            assert!(fstat.current_composition_rate.numerator > 0);
            assert!(fstat.next_estimated_frame_time >= fstat.current_time);
            assert_eq!((fstat_guard[0], fstat_guard[41]), (0xdd, 0xdd));

            let mut extra = [0x44u8; 20];
            assert_eq!(
                NtDCompositionGetFrameStatistics(fstat_out, extra.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(extra[..4], 0xb000u32.to_le_bytes());
            assert_eq!(extra[16..], [0; 4]);
            assert_eq!(
                fstat.current_composition_rate.numerator as i64,
                fstat.time_frequency
            );
            let period = i64::from(fstat.current_composition_rate.denominator);
            assert_eq!(
                (fstat.next_estimated_frame_time - fstat.last_frame_time) % period,
                0
            );
            assert_eq!(
                NtDCompositionGetFrameStatistics(null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );

            // NtDCompositionGetStatistics (24B frame stats + 28B target IDs).
            let mut cstats_guard = [0x11u8; 26];
            let cstats_out = cstats_guard
                .as_mut_ptr()
                .add(1)
                .cast::<CompositionFrameStats>();
            let mut actual = 0u32;
            assert_eq!(
                NtDCompositionGetStatistics(fid_out, cstats_out, 0, null_mut(), &mut actual),
                STATUS_SUCCESS
            );
            assert_eq!(actual, 1);
            assert_eq!((cstats_guard[0], cstats_guard[25]), (0x11, 0x11));

            let mut tid_guard = [0x22u8; 30];
            let tid_out = tid_guard
                .as_mut_ptr()
                .add(1)
                .cast::<CompositionTargetId>();
            assert_eq!(
                NtDCompositionGetStatistics(fid_out, cstats_out, 1, tid_out, &mut actual),
                STATUS_SUCCESS
            );
            let tid = tid_out.read_unaligned();
            assert_eq!(tid.unique_id, hwnd as u32);
            assert_eq!((tid_guard[0], tid_guard[29]), (0x22, 0x22));

            // Negative checks for NtDCompositionGetStatistics.
            assert_eq!(
                NtDCompositionGetStatistics(
                    fid_out,
                    cstats_out,
                    COMPOSITION_STATS_MAX_TARGETS + 1,
                    tid_out,
                    &mut actual
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetStatistics(fid_out, cstats_out, 1, null_mut(), &mut actual),
                STATUS_INVALID_PARAMETER
            );
            let unknown_id = 0x00ff_ffff_ffff_ffffu64;
            assert_eq!(
                NtDCompositionGetStatistics(&unknown_id, cstats_out, 0, null_mut(), &mut actual),
                STATUS_NOT_FOUND
            );

            // NtDCompositionGetTargetStatistics (72B target stats).
            let mut tstat_guard = [0x33u8; 74];
            let tstat_out = tstat_guard
                .as_mut_ptr()
                .add(1)
                .cast::<CompositionTargetStats>();
            assert_eq!(
                NtDCompositionGetTargetStatistics(fid_out, tid_out, tstat_out),
                STATUS_SUCCESS
            );
            let ts1 = tstat_out.read_unaligned();
            assert!(ts1.present_time > 0);
            assert!(ts1.vblank_duration > 0);
            assert!(ts1.presented_stats.present_count >= 1);
            assert_eq!(ts1.completed_stats, ts1.presented_stats);
            assert_eq!((tstat_guard[0], tstat_guard[73]), (0x33, 0x33));

            // Second commit advances frame ID and target present count.
            assert_eq!(dev_commit(dev), S_OK);
            assert_eq!(
                NtDCompositionGetFrameId(frames::COMPOSITION_FRAME_ID_CREATED, fid_out),
                STATUS_SUCCESS
            );
            let f2 = fid_out.read_unaligned();
            assert!(f2 > f1);
            assert_eq!(
                NtDCompositionGetTargetStatistics(fid_out, tid_out, tstat_out),
                STATUS_SUCCESS
            );
            let ts2 = tstat_out.read_unaligned();
            assert_eq!(
                ts2.presented_stats.present_count,
                ts1.presented_stats.present_count + 1
            );

            let mut bad_tid = tid;
            bad_tid.unique_id ^= 0x55;
            assert_eq!(
                NtDCompositionGetTargetStatistics(fid_out, &bad_tid, tstat_out),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                NtDCompositionGetTargetStatistics(null(), tid_out, tstat_out),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(teb::last_error(), 0x2718);

            let target_vtbl = *(target as *const *const usize);
            let target_release: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute_copy(&*target_vtbl.add(2));
            target_release(target);
            dev_release(dev);
        }
    }
}
