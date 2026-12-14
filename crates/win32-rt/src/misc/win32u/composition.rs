//! DirectComposition services shared with the runtime's local DComp and DWM.
//!
//! Wine 12.0-rc2 dlls/win32u/win32u.spec names these calls without types.
//! Native declarations follow System Informer's `phnt/include/ntuser.h`,
//! Windows SDK `<dcomp.h>` / `<dcomptypes.h>`, Microsoft Learn DirectComposition
//! documentation, and verified Windows 10/11 `win32kbase.sys` channel syscalls.

use crate::handles;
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
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};

const STATUS_GRAPHICS_PRESENT_OCCLUDED: NTSTATUS = 0xc01e_0006u32 as i32;
const STATUS_NOT_FOUND: NTSTATUS = 0xc000_0225u32 as i32;
const CHANNEL_SECTION_PAGE: usize = 0x1000;
const MAX_CHANNEL_SECTION_SIZE: usize = 64 * 1024 * 1024;

struct LocalChannel {
    batch_id: u32,
    batches: super::frame68::BatchHistory,
    completions: Arc<ChannelCompletions>,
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
static NEXT_CHANNEL_ID: AtomicU32 = AtomicU32::new(1);

// Visuals and shared sections use the same resource IDs. Serialize changes
// across the two tables through copyout and rollback, including destruction.
pub(super) fn resource_transaction() -> impl std::ops::Deref<Target = ()> {
    static RESOURCES: Mutex<()> = Mutex::new(());
    crate::thread::defer_lock(&RESOURCES)
}

pub(super) struct ChannelBatchInfo {
    pub section: memory::GuestReservation,
    pub connection_id: u64,
    pub shared_section_ids: Vec<u32>,
}

pub(super) fn channel_batch_info(channel: u32) -> Option<ChannelBatchInfo> {
    let channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    let state = channels.get(&channel)?;
    Some(ChannelBatchInfo {
        section: state.section,
        connection_id: state.connection_id,
        shared_section_ids: state.shared_sections.keys().copied().collect(),
    })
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

pub(super) fn commit_channel(
    channel: u32,
    sync: Option<&super::dconn::DCompSyncObject>,
) -> Result<u32, NTSTATUS> {
    let (batch, event, completions, capture) = {
        let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
        let state = channels.get_mut(&channel).ok_or(STATUS_INVALID_HANDLE)?;
        if sync.is_some_and(|s| !s.mark_committed()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        state.batch_id = state.batch_id.wrapping_add(1).max(1);
        state.batches.enqueue();
        state.completions.begin();
        (state.batch_id, state.commit_completion_event.clone(), state.completions.clone(),
            state.capture.take())
    };
    if let Some(capture) = capture {
        capture.complete();
    }
    super::cross124::on_channel_commit(channel);
    if let Some(sync) = sync {
        sync.wake_waiters();
    }
    if let Some(event) = event {
        event.set();
    }
    completions.finish();
    Ok(batch)
}

/// win32kbase 26100.863, RVAs 5e200, 5ded8 and 5e974. EDX selects one
/// completion or a drain. The 17763 DComp caller passes the same bit in R8D.
/// An idle channel does not wait for a future batch or consume a user event.
pub unsafe extern "win64" fn NtDCompositionWaitForChannel(channel: u32, all: BOOL) -> NTSTATUS {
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

// The local compositor has one process-wide frame timeline. Drain only
// previously submitted batches, without re-signalling channel events.
pub(crate) fn confirm_channel_batches(frame_id: u64) {
    let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    for ch in channels.values_mut() {
        ch.batches.confirm(ch.batch_id, frame_id);
    }
}

pub(super) fn release_channel_resources(channel: u32) -> Result<(), NTSTATUS> {
    let _resources = resource_transaction();
    let sections = {
        let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
        let state = channels.get_mut(&channel).ok_or(STATUS_INVALID_HANDLE)?;
        std::mem::take(&mut state.shared_sections)
    };
    // User section handles retain their own references. Drop only channel ownership.
    drop(sections);
    super::batch132::retire_channel(channel);
    Ok(())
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
    Ok(Some(ev))
}

fn alloc_channel_id(channels: &HashMap<u32, LocalChannel>) -> Option<u32> {
    for _ in 0..u32::MAX {
        let candidate = NEXT_CHANNEL_ID.fetch_add(1, Ordering::Relaxed);
        if candidate != 0 && !channels.contains_key(&candidate) {
            return Some(candidate);
        }
    }
    None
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
    if !memory::guest_io_accessible(channel_handle as usize, std::mem::size_of::<HANDLE>(), true)
        || !memory::guest_io_accessible(section_size as usize, std::mem::size_of::<usize>(), false)
        || !memory::guest_io_accessible(section_size as usize, std::mem::size_of::<usize>(), true)
        || !memory::guest_io_accessible(
            section_base_map_in_process as usize,
            std::mem::size_of::<*mut c_void>(),
            true,
        )
    {
        return STATUS_ACCESS_VIOLATION;
    }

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

    let connection_id = super::dconn::active_connection_id();
    let _resources = resource_transaction();
    let channel_id = {
        let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = alloc_channel_id(&channels) else {
            drop(channels);
            let err = teb::last_error();
            let _ = memory::release_guest_owned(section);
            teb::set_last_error(err);
            return STATUS_NO_MEMORY;
        };
        channels.insert(
            id,
            LocalChannel {
                batch_id: 0,
                batches: Default::default(),
                completions: Arc::default(),
                section,
                connection_id,
                connection_ids: [0, 0],
                shared_sections: HashMap::new(),
                capture: None,
                commit_completion_event: None,
            },
        );
        id
    };

    let write_ok = memory::write_guest_io_bytes(
        channel_handle.cast(),
        &(channel_id as usize).to_le_bytes(),
    )
    .is_ok()
        && memory::write_guest_io_bytes(section_size.cast(), &aligned.to_le_bytes()).is_ok()
        && memory::write_guest_io_bytes(
            section_base_map_in_process.cast(),
            &section.base().to_le_bytes(),
        )
        .is_ok();

    if !write_ok {
        CHANNELS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&channel_id);
        let err = teb::last_error();
        let _ = memory::release_guest_owned(section);
        teb::set_last_error(err);
        return STATUS_ACCESS_VIOLATION;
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
    let removed = CHANNELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    let Some(state) = removed else {
        return STATUS_INVALID_HANDLE;
    };
    super::tgl110::retire_channel(id);
    super::cross124::retire_channel(id);
    super::batch132::retire_channel(id);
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

/// Queries guest-local 40-byte `DCOMPOSITION_FRAME_STATISTICS`.
///
/// `additional_statistics` (optional 20-byte internal structure) is rejected
/// honestly with `STATUS_NOT_SUPPORTED` when non-null because its internal
/// field layout is undocumented.
pub unsafe extern "win64" fn NtDCompositionGetFrameStatistics(
    statistics: *mut dcomp::DCOMPOSITION_FRAME_STATISTICS,
    additional_statistics: *mut u8,
) -> NTSTATUS {
    if !memory::guest_io_accessible(
        statistics as usize,
        std::mem::size_of::<dcomp::DCOMPOSITION_FRAME_STATISTICS>(),
        true,
    ) {
        return STATUS_ACCESS_VIOLATION;
    }
    if !additional_statistics.is_null() {
        if !memory::guest_io_accessible(additional_statistics as usize, 20, true) {
            return STATUS_ACCESS_VIOLATION;
        }
        return STATUS_NOT_SUPPORTED;
    }
    if dwmapi::composition_clock().is_none() {
        return STATUS_GRAPHICS_PRESENT_OCCLUDED;
    }
    let bytes = frames::dcomp_frame_stats_to_le_bytes(frames::frame_statistics_snapshot());
    match write_guest_bytes(statistics.cast(), &bytes) {
        Ok(()) => STATUS_SUCCESS,
        Err(status) => status,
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
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtDCompositionGetFrameStatistics(null_mut(), null_mut()),
                STATUS_ACCESS_VIOLATION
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
