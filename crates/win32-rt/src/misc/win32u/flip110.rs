//! Guest-local FlipManager (`NtFlipObject*`) syscalls for `win32u.dll`
//! (`win32u::flip110`).
//!
//! # Implemented exports (15 `win32u.dll` syscalls)
//! - `NtFlipObjectCreate(shared_sync: HANDLE, out_handle: *mut HANDLE) -> NTSTATUS`
//! - `NtFlipObjectOpen(flip_handle: HANDLE, is_producer: u32, out_endpoint_handle: *mut HANDLE, out_event_handle: *mut HANDLE) -> NTSTATUS`
//! - `NtFlipObjectDisconnectEndpoint(flip_handle: HANDLE, is_producer: u32) -> NTSTATUS`
//! - `NtFlipObjectQueryEndpointConnected(flip_handle: HANDLE, is_producer: u32, out_connected: *mut u32) -> NTSTATUS`
//! - `NtFlipObjectQueryLostEvent(flip_handle: HANDLE, out_event_handle: *mut HANDLE) -> NTSTATUS`
//! - `NtFlipObjectAddPoolBuffer(flip_handle: HANDLE, pool_buffer_id: *const u64, shared_resource: HANDLE, adapter_luid: *const u64, prop_count: u32, props: *const u8) -> NTSTATUS`
//! - `NtFlipObjectRemovePoolBuffer(flip_handle: HANDLE, pool_buffer_id: *const u64) -> NTSTATUS`
//! - `NtFlipObjectQueryBufferAvailableEvent(flip_handle: HANDLE, pool_buffer_id: *const u64, out_event_handle: *mut HANDLE) -> NTSTATUS`
//! - `NtFlipObjectAddContent(flip_handle: HANDLE, content_id: *const u64, prop_count: u32, props: *const u8) -> NTSTATUS`
//! - `NtFlipObjectRemoveContent(flip_handle: HANDLE, content_id: *const u64) -> NTSTATUS`
//! - `NtFlipObjectSetContent(flip_handle: HANDLE, content_id: *const u64, pool_buffer_id: *const u64, prop_count: u32, props: *const u8) -> NTSTATUS`
//! - `NtFlipObjectEnablePresentStatisticsType(flip_handle: HANDLE, stats_type: u32, enable: u32) -> NTSTATUS`
//! - `NtFlipObjectConsumerPostMessage(flip_handle: HANDLE, prop_count: u32, props: *const u8) -> NTSTATUS`
//! - `NtFlipObjectQueryNextMessageToProducer(flip_handle: HANDLE, out_size: *mut u32) -> NTSTATUS`
//! - `NtFlipObjectReadNextMessageToProducer(flip_handle: HANDLE, buf_size: u32, out_buf: *mut u8) -> NTSTATUS`
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64 `dxgkrnl.sys`
//! (SHA-256 `661f4cfe5faeb04db2332a7b72c6473f83d523866f9b6588d56f51453777ecfb`,
//! `ImageBase 0x1c0000000`, matching `dxgkrnl.pdb` CodeView key
//! `5A51567343DA9DFE1538E9982F81A38A1`), retail `win32u.dll`
//! (SHA-256 `e3d7c79abd850ea500ef1b34a27727781c95ac33fc2a5f858b9a9c38017064cd`),
//! and `db/wine12_exports.tsv`:
//! - `NtFlipObjectCreate` (`0x98d60..0x98e31`, `FlipManagerObject::ObjectInit`
//!   `0x54e00`, `CFlipManager::Initialize` `0x54e30..0x55238`,
//!   `DxgkCompositionObject::Create` `0x3da20`):
//!   - Rejects `out_handle == NULL` with `STATUS_INVALID_PARAMETER`.
//!   - Optional `shared_sync` handle (`rcx`), if non-null, is resolved against
//!     `DxgkSharedSyncObject` (`0x55001..0x5503a`, access `0x1f0000`).
//!   - Creates three manual-reset (`NotificationEvent = 0`), initially
//!     nonsignaled events: consumer (`+0x120`), producer (`+0x128`), and lost
//!     (`+0x140`), plus `CDWMBackchannelManager` (`0x55240`: `max_depth = 0x400`,
//!     `enabled_mask = 0`, bound to `producer_event`).
//!   - Inserts a `DxgkCompositionObject` subtype `4` handle with access
//!     `0x000f0000` (`STANDARD_RIGHTS_REQUIRED`, neither consumer `0x1` nor
//!     producer `0x2`).
//! - `NtFlipObjectOpen` (`0x56e60..0x57043`, `CFlipManager::OpenEndpoint`
//!   `0x5d3b0..0x5d4ba`):
//!   - Rejects NULL `flip_handle`, `out_endpoint_handle`, or `out_event_handle`
//!     with `STATUS_INVALID_PARAMETER`; resolves handle with access `0`.
//!   - Grants access `0x2` (producer) when `is_producer != 0`, or `0x1`
//!     (consumer) when `is_producer == 0`, and returns a waitable handle to
//!     `producer_event` or `consumer_event`.
//!   - Opening the consumer endpoint on a DWM-bound FlipManager (`consumer == 1`)
//!     from a non-DWM process fails with `STATUS_ACCESS_DENIED` (`0x5d3f7..0x5d428`).
//!   - Same-process re-open of an already connected endpoint succeeds (`0x5d41e`).
//! - `NtFlipObjectDisconnectEndpoint` (`0x59810..0x598a6`,
//!   `FlipManagerObject::DisconnectEndpoint` `0x598ac`,
//!   `CFlipManager::ProcessProducerDisconnect` `0x5991c`,
//!   `CFlipManager::ProcessConsumerDisconnect` `0x1cac0`,
//!   `CFlipManager::Close` `0x5bb10`):
//!   - Requires producer access `0x2` when `is_producer != 0` or consumer
//!     access `0x1` when `is_producer == 0`.
//!   - Producer disconnect removes all producer contents and pool buffers
//!     (releasing buffer usage refs and signaling available events), clears the
//!     backchannel queue (resetting `producer_event`), and clears producer
//!     connection state. Consumer disconnect resets `consumer_event` and clears
//!     consumer connection state (no-op if DWM-bound `0x59906`).
//!   - Closing the last handle to the `FlipManagerObject` in the process
//!     (`ProcessHandleCount == 1` at `0x5bb2a`) disconnects both endpoints.
//! - `NtFlipObjectQueryEndpointConnected` (`0x277a0..0x278ff`):
//!   - Resolves handle with access `0`; writes `u32` `0` or `1` from consumer
//!     slot (`obj+0x50`) when `is_producer == 0` or producer slot (`obj+0x48`)
//!     when `is_producer != 0`.
//! - `NtFlipObjectQueryLostEvent` (`0x99000..0x9913b`):
//!   - Resolves handle with access `0`; opens a waitable handle to `lost_event`
//!     (`obj+0x160`, access `0x100001`).
//! - `NtFlipObjectAddPoolBuffer` (`0x52dc0..0x52f3d`,
//!   `CPoolBufferResource::Create` `0x53294..0x5351e`):
//!   - 6 arguments `(flip_handle, *const u64 pool_buffer_id, shared_resource,
//!     *const u64 adapter_luid, prop_count: u32, *const FlipPropertyItem props)`.
//!   - Requires producer access `0x2`, rejects duplicate `pool_buffer_id` with
//!     `STATUS_INVALID_PARAMETER`, resolves `shared_resource` as
//!     `DxgkSharedResource` (`0x532cd..0x532f9`), and creates a manual-reset,
//!     initially signaled `buffer_available_event` (`0x53382..0x533a2`).
//! - `NtFlipObjectRemovePoolBuffer` (`0x99150..0x9922a`,
//!   `CEndpointResourceStateManager::RemovePoolBufferState` `0x5c328`):
//!   - Requires producer access `0x2`; unbinds any producer content bound to
//!     that pool buffer (releasing usage refs and signaling `buffer_available_event`
//!     when refcount reaches 0) and removes the buffer.
//! - `NtFlipObjectQueryBufferAvailableEvent` (`0x57900..0x57a3e`,
//!   `CFlipManager::QueryBufferAvailableEvent` `0x57ab8`):
//!   - Requires producer access `0x2`; opens a waitable handle to the pool
//!     buffer's `buffer_available_event` (`0x57ad4..0x57b00`, access `0x1f0001`).
//! - `NtFlipObjectAddContent` (`0x52fd0..0x53108`,
//!   `CFlipManager::AddContent` `0x53550`, `CContentResource::Initialize`
//!   `0x537b0`, `FindProperty<FlipContentHCompSurf>` `0x538c8`):
//!   - Requires producer access `0x2`, rejects duplicate `content_id`.
//!   - If `props` contains GUID `13c96810-4fe9-4762-9d34-5b7b5a28a5c4`
//!     (`0xb96f8`, 8-byte `HANDLE`) with a non-null handle, resolves it as a
//!     `CompositionSurfaceHandle` requiring `COMPOSITIONOBJECT_WRITE` (`0x2`)
//!     and transitions consumer state to DWM-bound (`1`), failing with
//!     `STATUS_ACCESS_DENIED` if a non-DWM consumer is already connected.
//! - `NtFlipObjectRemoveContent` (`0x5aba0..0x5ac8f`,
//!   `CFlipManager::RemoveContent` `0x5ada8`, `CContentResourceState::Remove`
//!   `0x5b940`):
//!   - Requires producer access `0x2`; releases any bound pool buffer usage ref
//!     (signaling `buffer_available_event` when 0) and removes the content.
//! - `NtFlipObjectSetContent` (`0x25490..0x25609`,
//!   `CFlipManager::SetContent` `0x25c5c..0x25d64`,
//!   `CContentResourceState::SetBoundBuffer` `0x1f390`,
//!   `CPoolBufferResource::{Add,Remove}UsageReference` `0x1fe1c`/`0x1f330`):
//!   - 5 arguments `(flip_handle, *const u64 content_id, *const u64 pool_buffer_id,
//!     prop_count: u32, *const FlipPropertyItem props)`.
//!   - Requires producer access `0x2`. On non-DWM FlipManagers, the target
//!     pool buffer must exist and have `usage_ref == 0` (`0x25d0b..0x25d19`);
//!     on DWM-bound FlipManagers, `pool_buffer_id == NULL` (or unresolved `0`)
//!     unbinds the content buffer.
//!   - Binding transitions `usage_ref` `0 -> 1` and resets `buffer_available_event`;
//!     unbinding or rebinding transitions old buffer `1 -> 0` and signals its
//!     `buffer_available_event`.
//! - `NtFlipObjectEnablePresentStatisticsType` (`0x98e40..0x98f02`,
//!   `CDWMBackchannelManager::EnablePresentStatisticsType` `0x99dd0..0x99e1a`):
//!   - Requires producer access `0x2`; enables/disables bit 0/1/2 of the
//!     backchannel filter mask for `stats_type` `1`/`2`/`3` (other values
//!     return `STATUS_INVALID_PARAMETER`). Does not synthesize statistics.
//! - `NtFlipObjectConsumerPostMessage` (`0x272d0..0x273a0`,
//!   `CreateFlipPropertySetWorker<CFlipConsumerMessage>` `0x24db0`,
//!   `CDWMBackchannelManager::PostNewMessage` `0x4d580`,
//!   `CBackchannelManager::PostNewMessage` `0x4d620`):
//!   - Requires consumer access `0x1`; validates 32-byte `FlipPropertyItem`
//!     array (`guid[16]`, `size: u32`, `pad: u32`, `data: *const u8`), non-zero
//!     sizes, non-null data pointers, and `u32` overflow (`STATUS_INTEGER_OVERFLOW`).
//!   - Filters on GUID `c61fb26f-e968-4c5e-9baa-e64d8c4362a8` (`0xaa7c8`,
//!     4-byte `u32` type `1..=3`) against `enabled_mask`; enqueues up to `0x400`
//!     messages in FIFO order and signals `producer_event` on empty->non-empty.
//! - `NtFlipObjectQueryNextMessageToProducer` (`0x25200..0x2532a`):
//!   - Requires producer access `0x2`; returns `STATUS_UNSUCCESSFUL` when empty,
//!     or writes the front message's serialized byte size (`sum(16 + 4 + size)`).
//! - `NtFlipObjectReadNextMessageToProducer` (`0x25330..0x2547d`, serializer
//!   `0x25b5c..0x25c54`):
//!   - Requires producer access `0x2`; dequeues the front message (returning
//!     `STATUS_UNSUCCESSFUL` if empty) and resets `producer_event` when the
//!     queue becomes empty, then verifies `buf_size == serialized_size`
//!     (`STATUS_INVALID_PARAMETER` on mismatch) and writes `[guid(16) | len(4) |
//!     data(len)]*`.
//!
//! # Intentionally omitted `NtFlipObject*` rows (6)
//! - `NtFlipObjectConsumerBeginProcessPresent` (`0x2db10`),
//!   `NtFlipObjectConsumerAcquirePresent` (`0x27070`),
//!   `NtFlipObjectConsumerEndProcessPresent` (`0x1d070`),
//!   `NtFlipObjectConsumerQueryBufferInfo` (`0x603e0`),
//!   `NtFlipObjectConsumerAdjustUsageReference` (`0x98c70`), and
//!   `NtFlipObjectPresentCancel` (`0x98f10`): all depend on
//!   `NtTokenManagerCreateFlipObjectTokenHandle` (`0x95a50`) /
//!   `NtTokenManagerCreateFlipObjectReturnTokenHandle` (`0x26a50`) and session
//!   `CTokenManager` token submission to enqueue `CFlipPresentUpdate` entries
//!   and populate the consumer `CEndpointResourceStateManager` (`obj+0x88`).
//!   Without session `TokenManager` flip token delivery, the first four would
//!   be failure-only (`STATUS_UNSUCCESSFUL` / `STATUS_INVALID_PARAMETER`) and
//!   the last two would have no observable present-queue state transition.
//! - `NtFlipObjectSetMaximumBackchannelQueueDepth` (present in retail Windows
//!   10 `10.0.19041.7940` `win32u.dll` / `dxgkrnl.sys`, removed in Windows 11)
//!   is implemented in `win32u::flip152` and updates this module's per-object
//!   backchannel depth limit.
//!
//! # Documented limits
//! - Strictly single-process, guest-local kernel objects and events; no
//!   external DWM compositor process, cross-process handle sharing, hardware
//!   scanout, or synthetic present statistics are fabricated.

use crate::handles::{self, Event, KObject};
use crate::kernel32::memory;
use crate::misc::dcomp;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
    STATUS_UNSUCCESSFUL,
};
use crate::types::{HANDLE, NTSTATUS};
use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

const STATUS_INTEGER_OVERFLOW: NTSTATUS = 0xC000_0095u32 as i32;

const FLIP_CONSUMER_ACCESS: u32 = 0x0000_0001;
const FLIP_PRODUCER_ACCESS: u32 = 0x0000_0002;
const FLIP_CREATE_ACCESS: u32 = 0x000F_0000;

const FLIP_PROPERTY_ITEM_SIZE: usize = 32;
const FLIP_PROPERTY_HEADER_SIZE: u32 = 20;
const DEFAULT_MAX_BACKCHANNEL_QUEUE_DEPTH: u32 = 0x400;
const MAX_PROPERTY_SET_BYTES: usize = 16 * 1024 * 1024;

/// `_GUID_c61fb26f_e968_4c5e_9baa_e64d8c4362a8` (`dxgkrnl.sys` `0xaa7c8`):
/// `KernelPresentStatisticsType` property filter key for `CDWMBackchannelManager`.
const GUID_PRESENT_STATISTICS_TYPE: [u8; 16] = [
    0x6f, 0xb2, 0x1f, 0xc6, 0x68, 0xe9, 0x5e, 0x4c,
    0x9b, 0xaa, 0xe6, 0x4d, 0x8c, 0x43, 0x62, 0xa8,
];

/// `_GUID_13c96810_4fe9_4762_9d34_5b7b5a28a5c4` (`dxgkrnl.sys` `0xb96f8`):
/// `FlipContentHCompSurf` composition-surface handle property key for `CContentResource`.
const GUID_FLIP_CONTENT_HCOMPSURF: [u8; 16] = [
    0x10, 0x68, 0xc9, 0x13, 0xe9, 0x4f, 0x62, 0x47,
    0x9d, 0x34, 0x5b, 0x7b, 0x5a, 0x28, 0xa5, 0xc4,
];

#[derive(Clone)]
struct FlipPropertyEntry {
    guid: [u8; 16],
    data: Vec<u8>,
}

#[derive(Clone)]
struct FlipPropertySet {
    items: Vec<FlipPropertyEntry>,
    serialized_size: u32,
}

impl FlipPropertySet {
    fn find_bytes(&self, guid: &[u8; 16], expected_len: usize) -> Option<&[u8]> {
        self.items
            .iter()
            .find(|item| &item.guid == guid && item.data.len() == expected_len)
            .map(|item| item.data.as_slice())
    }

    fn serialize(&self) -> Result<Vec<u8>, NTSTATUS> {
        let total = self.serialized_size as usize;
        let mut out = Vec::new();
        out.try_reserve_exact(total).map_err(|_| STATUS_NO_MEMORY)?;
        for item in &self.items {
            out.extend_from_slice(&item.guid);
            out.extend_from_slice(&(item.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&item.data);
        }
        Ok(out)
    }
}

struct PoolBuffer {
    _shared_resource: Arc<dyn KObject>,
    _adapter_luid: u64,
    _properties: Option<FlipPropertySet>,
    available_event: Arc<Event>,
    usage_refs: u32,
}

impl PoolBuffer {
    fn add_usage_ref(&mut self) {
        if self.usage_refs == 0 {
            self.available_event.reset();
        }
        self.usage_refs = self.usage_refs.saturating_add(1);
    }

    fn remove_usage_ref(&mut self) {
        if self.usage_refs == 0 {
            return;
        }
        self.usage_refs -= 1;
        if self.usage_refs == 0 {
            self.available_event.set();
        }
    }
}

struct ContentResource {
    _properties: Option<FlipPropertySet>,
    _comp_surface: Option<Arc<dyn KObject>>,
    bound_buffer: Option<Arc<Mutex<PoolBuffer>>>,
    _bound_properties: Option<FlipPropertySet>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConsumerState {
    Disconnected,
    Connected,
    DwmBound,
}

struct FlipManagerState {
    producer_connected: bool,
    consumer: ConsumerState,
    pool_buffers: HashMap<u64, Arc<Mutex<PoolBuffer>>>,
    contents: HashMap<u64, ContentResource>,
    enabled_present_stats_mask: u8,
    max_backchannel_queue_depth: u32,
    backchannel_queue: VecDeque<FlipPropertySet>,
}

impl FlipManagerState {
    fn new() -> Self {
        Self {
            producer_connected: false,
            consumer: ConsumerState::Disconnected,
            pool_buffers: HashMap::new(),
            contents: HashMap::new(),
            enabled_present_stats_mask: 0,
            max_backchannel_queue_depth: DEFAULT_MAX_BACKCHANNEL_QUEUE_DEPTH,
            backchannel_queue: VecDeque::new(),
        }
    }

    fn disconnect_producer(&mut self, producer_event: &Event) {
        for (_, mut content) in self.contents.drain() {
            if let Some(buf) = content.bound_buffer.take() {
                lock_buf(&buf).remove_usage_ref();
            }
        }
        self.pool_buffers.clear();
        self.backchannel_queue.clear();
        producer_event.reset();
        self.producer_connected = false;
    }

    fn disconnect_consumer(&mut self, consumer_event: &Event, force_dwm: bool) {
        if !force_dwm && self.consumer == ConsumerState::DwmBound {
            return;
        }
        consumer_event.reset();
        self.consumer = ConsumerState::Disconnected;
    }
}

struct FlipManagerInner {
    state: Mutex<FlipManagerState>,
    consumer_event: Arc<Event>,
    producer_event: Arc<Event>,
    lost_event: Arc<Event>,
    _shared_sync: Option<Arc<dyn KObject>>,
    open_handles: AtomicUsize,
}

impl FlipManagerInner {
    fn new(shared_sync: Option<Arc<dyn KObject>>) -> Self {
        Self {
            state: Mutex::new(FlipManagerState::new()),
            consumer_event: Arc::new(Event::new(true, false, None)),
            producer_event: Arc::new(Event::new(true, false, None)),
            lost_event: Arc::new(Event::new(true, false, None)),
            _shared_sync: shared_sync,
            open_handles: AtomicUsize::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, FlipManagerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn on_last_handle_closed(&self) {
        let mut st = self.lock();
        st.disconnect_consumer(&self.consumer_event, true);
        st.disconnect_producer(&self.producer_event);
    }
}

struct FlipHandleObject {
    inner: Arc<FlipManagerInner>,
    access: u32,
}

impl KObject for FlipHandleObject {
    fn type_name(&self) -> &'static str {
        "DxgkCompositionObject"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn on_handle_open(&self) {
        self.inner.open_handles.fetch_add(1, Ordering::AcqRel);
    }

    fn on_handle_close(&self) {
        if self.inner.open_handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.inner.on_last_handle_closed();
        }
    }

    fn has_open_handles(&self) -> bool {
        self.inner.open_handles.load(Ordering::Acquire) != 0
    }
}

fn lock_buf(buf: &Mutex<PoolBuffer>) -> MutexGuard<'_, PoolBuffer> {
    buf.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_pseudo_or_null(h: HANDLE) -> bool {
    h.is_null() || h == handles::CURRENT_PROCESS || h == handles::CURRENT_THREAD
}

fn resolve_flip_handle(
    handle: HANDLE,
    desired_access: u32,
) -> Result<Arc<FlipManagerInner>, NTSTATUS> {
    if is_pseudo_or_null(handle) {
        return Err(STATUS_INVALID_HANDLE);
    }
    let obj = handles::get(handle).ok_or(STATUS_INVALID_HANDLE)?;
    let flip = obj
        .as_any()
        .downcast_ref::<FlipHandleObject>()
        .ok_or(STATUS_OBJECT_TYPE_MISMATCH)?;
    if (flip.access & desired_access) != desired_access {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(Arc::clone(&flip.inner))
}

fn resolve_kmt_object(handle: HANDLE, expected_type: &str) -> Result<Arc<dyn KObject>, NTSTATUS> {
    if is_pseudo_or_null(handle) {
        return Err(STATUS_INVALID_HANDLE);
    }
    let obj = handles::get(handle).ok_or(STATUS_INVALID_HANDLE)?;
    if obj.type_name() != expected_type {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    Ok(obj)
}

unsafe fn read_guest_bytes(ptr: *const u8, len: usize) -> Result<Vec<u8>, NTSTATUS> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let addr = ptr as usize;
    if !memory::guest_io_accessible(addr, len, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| STATUS_NO_MEMORY)?;
    out.resize(len, 0);
    if memory::read_guest_io_bytes(ptr, &mut out).is_err() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(out)
}

unsafe fn read_guest_u64(ptr: *const u64) -> Result<u64, NTSTATUS> {
    let addr = ptr as usize;
    if !memory::guest_io_accessible(addr, 8, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut buf = [0u8; 8];
    if memory::read_guest_io_bytes(ptr.cast(), &mut buf).is_err() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(u64::from_le_bytes(buf))
}

unsafe fn write_guest_bytes(ptr: *mut u8, bytes: &[u8]) -> Result<(), NTSTATUS> {
    if bytes.is_empty() {
        return Ok(());
    }
    let addr = ptr as usize;
    if !memory::guest_io_accessible(addr, bytes.len(), true) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    if memory::write_guest_io_bytes(ptr, bytes).is_err() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(())
}

unsafe fn write_guest_u32(ptr: *mut u32, value: u32) -> Result<(), NTSTATUS> {
    write_guest_bytes(ptr.cast(), &value.to_le_bytes())
}

unsafe fn write_guest_handle(ptr: *mut HANDLE, handle: HANDLE) -> Result<(), NTSTATUS> {
    write_guest_bytes(ptr.cast(), &(handle as usize as u64).to_le_bytes())
}

/// Captures a guest `FlipPropertyItem[count]` array matching
/// `CreateFlipPropertySetWorker` (`dxgkrnl.sys` `0x256a0` / `0x24db0`).
unsafe fn capture_property_set(
    count: u32,
    items: *const u8,
) -> Result<Option<FlipPropertySet>, NTSTATUS> {
    if count == 0 {
        return Ok(None);
    }
    if items.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let array_bytes = count
        .checked_mul(FLIP_PROPERTY_ITEM_SIZE as u32)
        .ok_or(STATUS_INTEGER_OVERFLOW)? as usize;
    if array_bytes > MAX_PROPERTY_SET_BYTES {
        return Err(STATUS_NO_MEMORY);
    }
    let raw_items = read_guest_bytes(items, array_bytes)?;

    let mut total_payload = 0u32;
    let mut serialized_size = 0u32;
    let mut specs = Vec::new();
    specs
        .try_reserve_exact(count as usize)
        .map_err(|_| STATUS_NO_MEMORY)?;

    for idx in 0..count as usize {
        let base = idx * FLIP_PROPERTY_ITEM_SIZE;
        let mut guid = [0u8; 16];
        guid.copy_from_slice(&raw_items[base..base + 16]);
        let size = u32::from_le_bytes(raw_items[base + 16..base + 20].try_into().unwrap());
        let data_ptr =
            u64::from_le_bytes(raw_items[base + 24..base + 32].try_into().unwrap()) as usize
                as *const u8;
        if size == 0 || data_ptr.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        total_payload = total_payload
            .checked_add(size)
            .ok_or(STATUS_INTEGER_OVERFLOW)?;
        serialized_size = serialized_size
            .checked_add(FLIP_PROPERTY_HEADER_SIZE)
            .and_then(|v| v.checked_add(size))
            .ok_or(STATUS_INTEGER_OVERFLOW)?;
        specs.push((guid, size as usize, data_ptr));
    }

    if total_payload as usize > MAX_PROPERTY_SET_BYTES {
        return Err(STATUS_NO_MEMORY);
    }

    let mut entries = Vec::new();
    entries
        .try_reserve_exact(specs.len())
        .map_err(|_| STATUS_NO_MEMORY)?;
    for (guid, size, data_ptr) in specs {
        let data = read_guest_bytes(data_ptr, size)?;
        entries.push(FlipPropertyEntry { guid, data });
    }

    Ok(Some(FlipPropertySet {
        items: entries,
        serialized_size,
    }))
}

fn stats_type_bit(stats_type: u32) -> Option<u8> {
    match stats_type {
        1 => Some(1 << 0),
        2 => Some(1 << 1),
        3 => Some(1 << 2),
        _ => None,
    }
}

/// Creates a local `FlipManagerObject` handle (`STANDARD_RIGHTS_REQUIRED` `0xf0000`).
pub unsafe extern "win64" fn NtFlipObjectCreate(
    shared_sync: HANDLE,
    out_handle: *mut HANDLE,
) -> NTSTATUS {
    if out_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let sync_obj = if shared_sync.is_null() {
        None
    } else {
        match resolve_kmt_object(shared_sync, "DxgkSharedSyncObject") {
            Ok(obj) => Some(obj),
            Err(status) => return status,
        }
    };
    let inner = Arc::new(FlipManagerInner::new(sync_obj));
    let handle = handles::insert(Arc::new(FlipHandleObject {
        inner,
        access: FLIP_CREATE_ACCESS,
    }));
    if let Err(status) = write_guest_handle(out_handle, handle) {
        handles::close(handle);
        return status;
    }
    STATUS_SUCCESS
}

/// Opens a producer (`is_producer != 0`) or consumer (`is_producer == 0`)
/// endpoint handle and its associated waitable notification event handle.
pub unsafe extern "win64" fn NtFlipObjectOpen(
    flip_handle: HANDLE,
    is_producer: u32,
    out_endpoint_handle: *mut HANDLE,
    out_event_handle: *mut HANDLE,
) -> NTSTATUS {
    if flip_handle.is_null() || out_endpoint_handle.is_null() || out_event_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inner = match resolve_flip_handle(flip_handle, 0) {
        Ok(obj) => obj,
        Err(status) => return status,
    };

    let producer = is_producer != 0;
    let mut state = inner.lock();
    if !producer && state.consumer == ConsumerState::DwmBound {
        return STATUS_ACCESS_DENIED;
    }
    if !memory::guest_io_accessible(out_endpoint_handle as usize, 8, true)
        || !memory::guest_io_accessible(out_event_handle as usize, 8, true)
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if (out_endpoint_handle as usize).abs_diff(out_event_handle as usize) < 8 {
        return STATUS_INVALID_PARAMETER;
    }

    let (endpoint_access, event_obj, prev_producer, prev_consumer) = if producer {
        let prev = state.producer_connected;
        state.producer_connected = true;
        (
            FLIP_PRODUCER_ACCESS,
            Arc::clone(&inner.producer_event) as Arc<dyn KObject>,
            prev,
            state.consumer,
        )
    } else {
        let prev = state.consumer;
        state.consumer = ConsumerState::Connected;
        (
            FLIP_CONSUMER_ACCESS,
            Arc::clone(&inner.consumer_event) as Arc<dyn KObject>,
            state.producer_connected,
            prev,
        )
    };
    drop(state);

    let endpoint_handle = handles::insert(Arc::new(FlipHandleObject {
        inner: Arc::clone(&inner),
        access: endpoint_access,
    }));
    let event_handle = handles::insert(event_obj);

    if let Err(status) = write_guest_handle(out_endpoint_handle, endpoint_handle)
        .and_then(|()| write_guest_handle(out_event_handle, event_handle))
    {
        handles::close(event_handle);
        handles::close(endpoint_handle);
        let mut rollback = inner.lock();
        if producer {
            rollback.producer_connected = prev_producer;
        } else {
            rollback.consumer = prev_consumer;
        }
        return status;
    }

    STATUS_SUCCESS
}

/// Disconnects the producer (`is_producer != 0`) or consumer (`is_producer == 0`)
/// endpoint of a `FlipManagerObject`.
pub unsafe extern "win64" fn NtFlipObjectDisconnectEndpoint(
    flip_handle: HANDLE,
    is_producer: u32,
) -> NTSTATUS {
    if flip_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let producer = is_producer != 0;
    let required = if producer {
        FLIP_PRODUCER_ACCESS
    } else {
        FLIP_CONSUMER_ACCESS
    };
    let inner = match resolve_flip_handle(flip_handle, required) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let mut state = inner.lock();
    if producer {
        state.disconnect_producer(&inner.producer_event);
    } else {
        state.disconnect_consumer(&inner.consumer_event, false);
    }
    STATUS_SUCCESS
}

/// Queries whether the producer (`is_producer != 0`) or consumer
/// (`is_producer == 0`) endpoint is currently connected (`0` or `1`).
pub unsafe extern "win64" fn NtFlipObjectQueryEndpointConnected(
    flip_handle: HANDLE,
    is_producer: u32,
    out_connected: *mut u32,
) -> NTSTATUS {
    if flip_handle.is_null() || out_connected.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inner = match resolve_flip_handle(flip_handle, 0) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let connected = {
        let state = inner.lock();
        if is_producer != 0 {
            state.producer_connected
        } else {
            state.consumer != ConsumerState::Disconnected
        }
    };
    match write_guest_u32(out_connected, u32::from(connected)) {
        Ok(()) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

/// Opens a waitable handle to the `FlipManagerObject`'s lost-state event.
pub unsafe extern "win64" fn NtFlipObjectQueryLostEvent(
    flip_handle: HANDLE,
    out_event_handle: *mut HANDLE,
) -> NTSTATUS {
    if flip_handle.is_null() || out_event_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inner = match resolve_flip_handle(flip_handle, 0) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let event_handle = handles::insert(Arc::clone(&inner.lost_event) as Arc<dyn KObject>);
    if let Err(status) = write_guest_handle(out_event_handle, event_handle) {
        handles::close(event_handle);
        return status;
    }
    STATUS_SUCCESS
}

/// Registers a producer pool buffer backed by a guest `DxgkSharedResource`
/// handle with an initially signaled `buffer_available_event`.
pub unsafe extern "win64" fn NtFlipObjectAddPoolBuffer(
    flip_handle: HANDLE,
    pool_buffer_id: *const u64,
    shared_resource: HANDLE,
    adapter_luid: *const u64,
    prop_count: u32,
    props: *const u8,
) -> NTSTATUS {
    if flip_handle.is_null()
        || pool_buffer_id.is_null()
        || shared_resource.is_null()
        || adapter_luid.is_null()
    {
        return STATUS_INVALID_PARAMETER;
    }
    let luid = match read_guest_u64(adapter_luid) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let buffer_id = match read_guest_u64(pool_buffer_id) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let properties = match capture_property_set(prop_count, props) {
        Ok(p) => p,
        Err(status) => return status,
    };
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };

    let mut state = inner.lock();
    if state.pool_buffers.contains_key(&buffer_id) {
        return STATUS_INVALID_PARAMETER;
    }
    let resource = match resolve_kmt_object(shared_resource, "DxgkSharedResource") {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    if state.pool_buffers.try_reserve(1).is_err() {
        return STATUS_NO_MEMORY;
    }
    let buffer = Arc::new(Mutex::new(PoolBuffer {
        _shared_resource: resource,
        _adapter_luid: luid,
        _properties: properties,
        available_event: Arc::new(Event::new(true, true, None)),
        usage_refs: 0,
    }));
    state.pool_buffers.insert(buffer_id, buffer);
    STATUS_SUCCESS
}

/// Removes a producer pool buffer, unbinding it from any producer content that
/// currently references it and signaling its availability event when unused.
pub unsafe extern "win64" fn NtFlipObjectRemovePoolBuffer(
    flip_handle: HANDLE,
    pool_buffer_id: *const u64,
) -> NTSTATUS {
    if flip_handle.is_null() || pool_buffer_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let buffer_id = match read_guest_u64(pool_buffer_id) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let mut state = inner.lock();
    let Some(removed) = state.pool_buffers.remove(&buffer_id) else {
        return STATUS_INVALID_PARAMETER;
    };
    for content in state.contents.values_mut() {
        if content
            .bound_buffer
            .as_ref()
            .is_some_and(|bound| Arc::ptr_eq(bound, &removed))
        {
            content.bound_buffer = None;
            lock_buf(&removed).remove_usage_ref();
        }
    }
    STATUS_SUCCESS
}

/// Opens a waitable handle to a producer pool buffer's availability event.
pub unsafe extern "win64" fn NtFlipObjectQueryBufferAvailableEvent(
    flip_handle: HANDLE,
    pool_buffer_id: *const u64,
    out_event_handle: *mut HANDLE,
) -> NTSTATUS {
    if flip_handle.is_null() || pool_buffer_id.is_null() || out_event_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let buffer_id = match read_guest_u64(pool_buffer_id) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let event = {
        let state = inner.lock();
        let Some(buf) = state.pool_buffers.get(&buffer_id) else {
            return STATUS_INVALID_PARAMETER;
        };
        let buffer = lock_buf(buf);
        Arc::clone(&buffer.available_event) as Arc<dyn KObject>
    };
    let event_handle = handles::insert(event);
    if let Err(status) = write_guest_handle(out_event_handle, event_handle) {
        handles::close(event_handle);
        return status;
    }
    STATUS_SUCCESS
}

/// Adds a producer content resource, validating any `FlipContentHCompSurf`
/// composition-surface binding property.
pub unsafe extern "win64" fn NtFlipObjectAddContent(
    flip_handle: HANDLE,
    content_id: *const u64,
    prop_count: u32,
    props: *const u8,
) -> NTSTATUS {
    if flip_handle.is_null() || content_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let cid = match read_guest_u64(content_id) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let properties = match capture_property_set(prop_count, props) {
        Ok(p) => p,
        Err(status) => return status,
    };
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };

    let mut state = inner.lock();
    if state.contents.contains_key(&cid) {
        return STATUS_INVALID_PARAMETER;
    }

    let mut bind_dwm = false;
    let comp_surface = if let Some(raw_handle) = properties
        .as_ref()
        .and_then(|p| p.find_bytes(&GUID_FLIP_CONTENT_HCOMPSURF, 8))
    {
        let h_surf =
            u64::from_le_bytes(raw_handle.try_into().unwrap()) as usize as HANDLE;
        if h_surf.is_null() {
            None
        } else if h_surf == handles::CURRENT_PROCESS || h_surf == handles::CURRENT_THREAD {
            return STATUS_INVALID_HANDLE;
        } else if let Some((_luid, access)) = dcomp::composition_surface_info(h_surf) {
            if (access & dcomp::COMPOSITIONOBJECT_WRITE) == 0 {
                return STATUS_ACCESS_DENIED;
            }
            let Some(obj) = handles::get(h_surf) else {
                return STATUS_INVALID_HANDLE;
            };
            if state.consumer == ConsumerState::Connected {
                return STATUS_ACCESS_DENIED;
            }
            bind_dwm = true;
            Some(obj)
        } else if handles::get(h_surf).is_some() {
            return STATUS_OBJECT_TYPE_MISMATCH;
        } else {
            return STATUS_INVALID_HANDLE;
        }
    } else {
        None
    };

    if state.contents.try_reserve(1).is_err() {
        return STATUS_NO_MEMORY;
    }
    if bind_dwm {
        state.consumer = ConsumerState::DwmBound;
    }
    state.contents.insert(
        cid,
        ContentResource {
            _properties: properties,
            _comp_surface: comp_surface,
            bound_buffer: None,
            _bound_properties: None,
        },
    );
    STATUS_SUCCESS
}

/// Removes a producer content resource and releases any bound pool buffer ref.
pub unsafe extern "win64" fn NtFlipObjectRemoveContent(
    flip_handle: HANDLE,
    content_id: *const u64,
) -> NTSTATUS {
    if flip_handle.is_null() || content_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let cid = match read_guest_u64(content_id) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let mut state = inner.lock();
    let Some(mut removed) = state.contents.remove(&cid) else {
        return STATUS_INVALID_PARAMETER;
    };
    if let Some(buf) = removed.bound_buffer.take() {
        lock_buf(&buf).remove_usage_ref();
    }
    STATUS_SUCCESS
}

/// Binds (or on DWM-bound objects, unbinds) a producer content resource to a
/// pool buffer and optional property set, updating `buffer_available_event`
/// waitable state via pool buffer usage references.
pub unsafe extern "win64" fn NtFlipObjectSetContent(
    flip_handle: HANDLE,
    content_id: *const u64,
    pool_buffer_id: *const u64,
    prop_count: u32,
    props: *const u8,
) -> NTSTATUS {
    if flip_handle.is_null() || content_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let cid = match read_guest_u64(content_id) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let buf_id = if pool_buffer_id.is_null() {
        0u64
    } else {
        match read_guest_u64(pool_buffer_id) {
            Ok(v) => v,
            Err(status) => return status,
        }
    };
    let properties = if prop_count != 0 {
        match capture_property_set(prop_count, props) {
            Ok(p) => p,
            Err(status) => return status,
        }
    } else {
        None
    };
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };

    let mut state = inner.lock();
    if !state.contents.contains_key(&cid) {
        return STATUS_INVALID_PARAMETER;
    }
    let new_buf = state.pool_buffers.get(&buf_id).cloned();
    if state.consumer != ConsumerState::DwmBound {
        let Some(ref target) = new_buf else {
            return STATUS_INVALID_PARAMETER;
        };
        if lock_buf(target).usage_refs > 0 {
            return STATUS_INVALID_PARAMETER;
        }
    }

    let content = state.contents.get_mut(&cid).unwrap();
    let changed = match (&content.bound_buffer, &new_buf) {
        (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
        (None, None) => false,
        _ => true,
    };
    if changed {
        if let Some(ref target) = new_buf {
            lock_buf(target).add_usage_ref();
        }
        if let Some(old) = content.bound_buffer.take() {
            lock_buf(&old).remove_usage_ref();
        }
        content.bound_buffer = new_buf;
    }
    content._bound_properties = properties;
    STATUS_SUCCESS
}

/// Enables or disables backchannel delivery for `KernelPresentStatisticsType`
/// `1`, `2`, or `3` in `CDWMBackchannelManager`. Does not synthesize stats.
pub unsafe extern "win64" fn NtFlipObjectEnablePresentStatisticsType(
    flip_handle: HANDLE,
    stats_type: u32,
    enable: u32,
) -> NTSTATUS {
    if flip_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let Some(bit) = stats_type_bit(stats_type) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut state = inner.lock();
    if enable != 0 {
        state.enabled_present_stats_mask |= bit;
    } else {
        state.enabled_present_stats_mask &= !bit;
    }
    STATUS_SUCCESS
}

/// Posts a consumer backchannel message (`FlipPropertyItem[prop_count]`) to the
/// producer queue when its `KernelPresentStatisticsType` property is enabled,
/// signaling the producer endpoint event when transitioning empty -> non-empty.
pub unsafe extern "win64" fn NtFlipObjectConsumerPostMessage(
    flip_handle: HANDLE,
    prop_count: u32,
    props: *const u8,
) -> NTSTATUS {
    if flip_handle.is_null() || prop_count == 0 || props.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let msg = match capture_property_set(prop_count, props) {
        Ok(Some(m)) => m,
        Ok(None) => return STATUS_INVALID_PARAMETER,
        Err(status) => return status,
    };
    let inner = match resolve_flip_handle(flip_handle, FLIP_CONSUMER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };

    let Some(raw_kind) = msg.find_bytes(&GUID_PRESENT_STATISTICS_TYPE, 4) else {
        return STATUS_SUCCESS;
    };
    let kind = u32::from_le_bytes(raw_kind.try_into().unwrap());
    let Some(bit) = stats_type_bit(kind) else {
        return STATUS_SUCCESS;
    };

    let mut state = inner.lock();
    if (state.enabled_present_stats_mask & bit) == 0 {
        return STATUS_SUCCESS;
    }
    if state.backchannel_queue.len() >= state.max_backchannel_queue_depth as usize {
        return STATUS_SUCCESS;
    }
    // A count limit alone allows 1024 individually valid 16 MiB messages.
    let queued: usize = state.backchannel_queue.iter().map(|m| m.serialized_size as usize).sum();
    if queued + msg.serialized_size as usize > 64 * 1024 * 1024 {
        return STATUS_NO_MEMORY;
    }
    if state.backchannel_queue.is_empty() {
        inner.producer_event.set();
    }
    state.backchannel_queue.push_back(msg);
    STATUS_SUCCESS
}

/// Queries the serialized byte length of the next queued consumer message
/// waiting for the producer, or returns `STATUS_UNSUCCESSFUL` if empty.
pub unsafe extern "win64" fn NtFlipObjectQueryNextMessageToProducer(
    flip_handle: HANDLE,
    out_size: *mut u32,
) -> NTSTATUS {
    if flip_handle.is_null() || out_size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let size = {
        let state = inner.lock();
        let Some(front) = state.backchannel_queue.front() else {
            return STATUS_UNSUCCESSFUL;
        };
        front.serialized_size
    };
    match write_guest_u32(out_size, size) {
        Ok(()) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

/// Dequeues the next consumer message to the producer (resetting the producer
/// endpoint event when the queue drains) and writes its serialized property
/// stream if `buf_size` exactly matches the queued message size.
pub unsafe extern "win64" fn NtFlipObjectReadNextMessageToProducer(
    flip_handle: HANDLE,
    buf_size: u32,
    out_buf: *mut u8,
) -> NTSTATUS {
    if flip_handle.is_null() || buf_size == 0 || out_buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let msg = {
        let mut state = inner.lock();
        let Some(front) = state.backchannel_queue.pop_front() else {
            return STATUS_UNSUCCESSFUL;
        };
        if state.backchannel_queue.is_empty() {
            inner.producer_event.reset();
        }
        front
    };
    if buf_size != msg.serialized_size {
        return STATUS_INVALID_PARAMETER;
    }
    let wire = match msg.serialize() {
        Ok(w) => w,
        Err(status) => return status,
    };
    match write_guest_bytes(out_buf, &wire) {
        Ok(()) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

/// Updates `CDWMBackchannelManager::max_queue_depth` (`+0x1c`) for a
/// producer-authorized `FlipManagerObject` handle without truncating
/// already-queued messages (`dxgkrnl.sys` `10.0.19041.7940` `0x06a9a0..0x06aa4b`).
pub(super) fn set_max_backchannel_queue_depth(flip_handle: HANDLE, max_depth: u32) -> NTSTATUS {
    if flip_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let inner = match resolve_flip_handle(flip_handle, FLIP_PRODUCER_ACCESS) {
        Ok(obj) => obj,
        Err(status) => return status,
    };
    let mut state = inner.lock();
    state.max_backchannel_queue_depth = max_depth;
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::adapter as dxgi;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::process::GetCurrentProcess;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, DuplicateHandle, WaitForSingleObject};
    use crate::misc::win32u::{adapter, composition, kmt};
    use crate::teb;
    use crate::types::{FALSE, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::ptr::{null, null_mut};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;

    const GUID_CUSTOM_PAYLOAD: [u8; 16] = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
        0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01,
    ];

    #[allow(dead_code)]
    #[repr(C)]
    struct FlipPropertyItem {
        guid: [u8; 16],
        size: u32,
        pad: u32,
        data: *const u8,
    }

    #[repr(align(4096))]
    struct AlignedPage([u8; 4096]);

    unsafe fn open_kmt_device() -> Option<(u32, u32, u64)> {
        let luid = dxgi::adapter_luid();
        if luid == 0 {
            return None;
        }
        let mut ad_pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        assert_eq!(adapter::open_from_luid(ad_pkt.as_mut_ptr().cast()), STATUS_SUCCESS);
        let ad = ad_pkt[2];

        let mut dev_buf = [0u8; 64];
        kmt::write(dev_buf.as_mut_ptr(), 0, ad);
        assert_eq!(kmt::NtGdiDdDDICreateDevice(dev_buf.as_mut_ptr()), STATUS_SUCCESS);
        let dev = kmt::read::<u32>(dev_buf.as_ptr(), 12);
        assert_ne!(dev, 0);
        Some((ad, dev, luid))
    }

    unsafe fn close_kmt_device(ad: u32, dev: u32) {
        assert_eq!(
            kmt::NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(dev).cast()),
            STATUS_SUCCESS
        );
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(ad).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_shared_resource(dev: u32, page: *mut u8) -> (u32, HANDLE) {
        let standard = [1u64, 4096u64, 0u64];
        let mut info = [0u8; 96];
        kmt::write(info.as_mut_ptr(), 8, page);
        let mut desc = [0u8; 72];
        kmt::write(desc.as_mut_ptr(), 0, dev);
        kmt::write(desc.as_mut_ptr(), 32, standard.as_ptr());
        kmt::write(desc.as_mut_ptr(), 44, 1u32);
        kmt::write(desc.as_mut_ptr(), 48, info.as_mut_ptr());
        kmt::write(desc.as_mut_ptr(), 56, 0x10063u32);
        assert_eq!(kmt::NtGdiDdDDICreateAllocation2(desc.as_mut_ptr()), STATUS_SUCCESS);
        let res = kmt::read::<u32>(desc.as_ptr(), 4);
        let mut nt_handle: HANDLE = null_mut();
        assert_eq!(
            kmt::NtGdiDdDDIShareObjects(1, &res, null(), 0x1000_0000, &mut nt_handle),
            STATUS_SUCCESS
        );
        (res, nt_handle)
    }

    unsafe fn make_shared_sync(dev: u32) -> (u32, HANDLE) {
        let mut desc = [0u8; 96];
        kmt::write(desc.as_mut_ptr(), 0, dev);
        kmt::write(desc.as_mut_ptr(), 8, 5u32); // MonitoredFence
        kmt::write(desc.as_mut_ptr(), 12, 3u32); // SHARED | NT_ONLY
        assert_eq!(
            kmt::NtGdiDdDDICreateSynchronizationObject2(desc.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let sync_token = kmt::read::<u32>(desc.as_ptr(), 88);
        let mut nt_handle: HANDLE = null_mut();
        assert_eq!(
            kmt::NtGdiDdDDIShareObjects(1, &sync_token, null(), 0x1000_0000, &mut nt_handle),
            STATUS_SUCCESS
        );
        (sync_token, nt_handle)
    }

    #[test]
    fn endpoint_lifecycle_messages_and_waitable_events() {
        unsafe {
            teb::set_last_error(0x1100_1234);

            let mut h_base: HANDLE = null_mut();
            assert_eq!(NtFlipObjectCreate(null_mut(), &mut h_base), STATUS_SUCCESS);
            assert!(!h_base.is_null());

            let mut conn = 99u32;
            assert_eq!(NtFlipObjectQueryEndpointConnected(h_base, 0, &mut conn), STATUS_SUCCESS);
            assert_eq!(conn, 0);
            assert_eq!(NtFlipObjectQueryEndpointConnected(h_base, 1, &mut conn), STATUS_SUCCESS);
            assert_eq!(conn, 0);

            // Base handle lacks producer/consumer access bits.
            assert_eq!(NtFlipObjectDisconnectEndpoint(h_base, 1), STATUS_ACCESS_DENIED);
            assert_eq!(NtFlipObjectDisconnectEndpoint(h_base, 0), STATUS_ACCESS_DENIED);
            assert_eq!(NtFlipObjectEnablePresentStatisticsType(h_base, 1, 1), STATUS_ACCESS_DENIED);

            // Query lost event works with base handle and starts nonsignaled.
            let mut h_lost: HANDLE = null_mut();
            assert_eq!(NtFlipObjectQueryLostEvent(h_base, &mut h_lost), STATUS_SUCCESS);
            assert!(!h_lost.is_null());
            assert_eq!(WaitForSingleObject(h_lost, 0), WAIT_TIMEOUT);

            // Open consumer and producer endpoints.
            let mut h_cons: HANDLE = null_mut();
            let mut h_cons_ev: HANDLE = null_mut();
            assert_eq!(NtFlipObjectOpen(h_base, 0, &mut h_cons, &mut h_cons_ev), STATUS_SUCCESS);
            assert_eq!(NtFlipObjectQueryEndpointConnected(h_base, 0, &mut conn), STATUS_SUCCESS);
            assert_eq!(conn, 1);
            assert_eq!(WaitForSingleObject(h_cons_ev, 0), WAIT_TIMEOUT);

            let mut h_prod: HANDLE = null_mut();
            let mut h_prod_ev: HANDLE = null_mut();
            assert_eq!(NtFlipObjectOpen(h_base, 1, &mut h_prod, &mut h_prod_ev), STATUS_SUCCESS);
            assert_eq!(NtFlipObjectQueryEndpointConnected(h_base, 1, &mut conn), STATUS_SUCCESS);
            assert_eq!(conn, 1);
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_TIMEOUT);

            // Cross-endpoint access is rejected.
            let mut next_sz = 0u32;
            assert_eq!(NtFlipObjectQueryNextMessageToProducer(h_cons, &mut next_sz), STATUS_ACCESS_DENIED);
            assert_eq!(NtFlipObjectEnablePresentStatisticsType(h_cons, 1, 1), STATUS_ACCESS_DENIED);
            assert_eq!(NtFlipObjectDisconnectEndpoint(h_cons, 1), STATUS_ACCESS_DENIED);
            assert_eq!(NtFlipObjectDisconnectEndpoint(h_prod, 0), STATUS_ACCESS_DENIED);

            // Empty backchannel returns STATUS_UNSUCCESSFUL.
            assert_eq!(NtFlipObjectQueryNextMessageToProducer(h_prod, &mut next_sz), STATUS_UNSUCCESSFUL);
            let mut scratch = [0u8; 64];
            assert_eq!(
                NtFlipObjectReadNextMessageToProducer(h_prod, 32, scratch.as_mut_ptr()),
                STATUS_UNSUCCESSFUL
            );

            // Message type 1 disabled initially: ConsumerPostMessage succeeds without enqueuing.
            let kind1: u32 = 1;
            let payload1 = [0xdeu8, 0xad, 0xbe, 0xef, 0x42];
            let items = [
                FlipPropertyItem {
                    guid: GUID_PRESENT_STATISTICS_TYPE,
                    size: 4,
                    pad: 0,
                    data: (&kind1 as *const u32).cast(),
                },
                FlipPropertyItem {
                    guid: GUID_CUSTOM_PAYLOAD,
                    size: payload1.len() as u32,
                    pad: 0,
                    data: payload1.as_ptr(),
                },
            ];
            assert_eq!(
                NtFlipObjectConsumerPostMessage(h_prod, 2, items.as_ptr().cast()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtFlipObjectConsumerPostMessage(h_cons, 2, items.as_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_TIMEOUT);
            assert_eq!(NtFlipObjectQueryNextMessageToProducer(h_prod, &mut next_sz), STATUS_UNSUCCESSFUL);

            // Enable type 1, reject invalid types 0 and 4.
            assert_eq!(NtFlipObjectEnablePresentStatisticsType(h_prod, 0, 1), STATUS_INVALID_PARAMETER);
            assert_eq!(NtFlipObjectEnablePresentStatisticsType(h_prod, 4, 1), STATUS_INVALID_PARAMETER);
            assert_eq!(NtFlipObjectEnablePresentStatisticsType(h_prod, 1, 1), STATUS_SUCCESS);

            // Post two messages; producer event signals on first and stays signaled until drain.
            assert_eq!(
                NtFlipObjectConsumerPostMessage(h_cons, 2, items.as_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_OBJECT_0);
            assert_eq!(
                NtFlipObjectConsumerPostMessage(h_cons, 1, items.as_ptr().cast()),
                STATUS_SUCCESS
            );

            let expected_sz = (20 + 4) + (20 + payload1.len() as u32);
            assert_eq!(NtFlipObjectQueryNextMessageToProducer(h_prod, &mut next_sz), STATUS_SUCCESS);
            assert_eq!(next_sz, expected_sz);

            let mut out = [0u8; 64];
            assert_eq!(
                NtFlipObjectReadNextMessageToProducer(h_prod, expected_sz, out.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(&out[0..16], &GUID_PRESENT_STATISTICS_TYPE);
            assert_eq!(u32::from_le_bytes(out[16..20].try_into().unwrap()), 4);
            assert_eq!(u32::from_le_bytes(out[20..24].try_into().unwrap()), 1);
            assert_eq!(&out[24..40], &GUID_CUSTOM_PAYLOAD);
            assert_eq!(u32::from_le_bytes(out[40..44].try_into().unwrap()), 5);
            assert_eq!(&out[44..49], &payload1);

            // Second message still queued -> producer event still signaled.
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_OBJECT_0);
            assert_eq!(NtFlipObjectQueryNextMessageToProducer(h_prod, &mut next_sz), STATUS_SUCCESS);
            assert_eq!(next_sz, 24);
            // Wrong buffer size dequeues and resets event on drain (retail 0x253db..0x2540f).
            assert_eq!(
                NtFlipObjectReadNextMessageToProducer(h_prod, 20, out.as_mut_ptr()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_TIMEOUT);
            assert_eq!(NtFlipObjectQueryNextMessageToProducer(h_prod, &mut next_sz), STATUS_UNSUCCESSFUL);

            // Post another message then verify DuplicateHandle + last-handle-close resets event.
            assert_eq!(
                NtFlipObjectConsumerPostMessage(h_cons, 1, items.as_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_OBJECT_0);

            let mut h_dup: HANDLE = null_mut();
            let cur = GetCurrentProcess();
            assert_eq!(
                DuplicateHandle(cur, h_prod, cur, &mut h_dup, 0, FALSE, DUPLICATE_SAME_ACCESS),
                TRUE
            );
            assert_eq!(CloseHandle(h_base), TRUE);
            assert_eq!(CloseHandle(h_cons), TRUE);
            assert_eq!(CloseHandle(h_prod), TRUE);
            // h_dup still keeps the kernel object alive and message queued.
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_OBJECT_0);
            assert_eq!(NtFlipObjectQueryNextMessageToProducer(h_dup, &mut next_sz), STATUS_SUCCESS);
            assert_eq!(next_sz, 24);
            // Closing last handle triggers CFlipManager::Close disconnect and resets producer_event.
            assert_eq!(CloseHandle(h_dup), TRUE);
            assert_eq!(WaitForSingleObject(h_prod_ev, 0), WAIT_TIMEOUT);
            teb::set_last_error(0x1100_1234);
            assert_eq!(NtFlipObjectQueryNextMessageToProducer(h_dup, &mut next_sz), STATUS_INVALID_HANDLE);
            assert_eq!(NtFlipObjectQueryEndpointConnected(h_dup, 1, &mut conn), STATUS_INVALID_HANDLE);
            assert_eq!(teb::last_error(), 0x1100_1234);

            assert_eq!(CloseHandle(h_prod_ev), TRUE);
            assert_eq!(CloseHandle(h_cons_ev), TRUE);
            assert_eq!(CloseHandle(h_lost), TRUE);
        }
    }

    #[test]
    fn pool_buffer_content_and_availability_event_transitions() {
        unsafe {
            let Some((ad, dev, luid)) = open_kmt_device() else {
                return;
            };
            let mut page1 = AlignedPage([0u8; 4096]);
            let mut page2 = AlignedPage([0u8; 4096]);
            let (res1, h_res1) = make_shared_resource(dev, page1.0.as_mut_ptr());
            let (res2, h_res2) = make_shared_resource(dev, page2.0.as_mut_ptr());
            let (sync_tok, h_sync) = make_shared_sync(dev);

            // NtFlipObjectCreate accepts real DxgkSharedSyncObject and rejects wrong type.
            let mut h_flip: HANDLE = null_mut();
            assert_eq!(
                NtFlipObjectCreate(h_res1, &mut h_flip),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(NtFlipObjectCreate(h_sync, &mut h_flip), STATUS_SUCCESS);

            let mut h_prod: HANDLE = null_mut();
            let mut h_prod_ev: HANDLE = null_mut();
            assert_eq!(NtFlipObjectOpen(h_flip, 1, &mut h_prod, &mut h_prod_ev), STATUS_SUCCESS);

            let buf1 = 101u64;
            let buf2 = 202u64;
            let content1 = 1001u64;
            let content2 = 1002u64;

            // Reject non-DxgkSharedResource handle in AddPoolBuffer.
            assert_eq!(
                NtFlipObjectAddPoolBuffer(h_prod, &buf1, h_sync, &luid, 0, null()),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                NtFlipObjectAddPoolBuffer(h_prod, &buf1, h_res1, &luid, 0, null()),
                STATUS_SUCCESS
            );
            // Duplicate pool_buffer_id rejected.
            assert_eq!(
                NtFlipObjectAddPoolBuffer(h_prod, &buf1, h_res1, &luid, 0, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtFlipObjectAddPoolBuffer(h_prod, &buf2, h_res2, &luid, 0, null()),
                STATUS_SUCCESS
            );

            // Buffer availability events start signaled.
            let mut h_avail1: HANDLE = null_mut();
            let mut h_avail2: HANDLE = null_mut();
            assert_eq!(
                NtFlipObjectQueryBufferAvailableEvent(h_prod, &buf1, &mut h_avail1),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtFlipObjectQueryBufferAvailableEvent(h_prod, &buf2, &mut h_avail2),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_avail1, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h_avail2, 0), WAIT_OBJECT_0);

            // Add content and bind buf1 -> avail1 becomes nonsignaled; busy buf1 cannot bind to content2.
            assert_eq!(NtFlipObjectAddContent(h_prod, &content1, 0, null()), STATUS_SUCCESS);
            assert_eq!(
                NtFlipObjectAddContent(h_prod, &content1, 0, null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(NtFlipObjectAddContent(h_prod, &content2, 0, null()), STATUS_SUCCESS);
            assert_eq!(
                NtFlipObjectSetContent(h_prod, &content1, &buf1, 0, null()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_avail1, 0), WAIT_TIMEOUT);
            assert_eq!(
                NtFlipObjectSetContent(h_prod, &content2, &buf1, 0, null()),
                STATUS_INVALID_PARAMETER
            );

            // Rebinding content1 to buf2 releases buf1 (avail1 signaled) and occupies buf2.
            assert_eq!(
                NtFlipObjectSetContent(h_prod, &content1, &buf2, 0, null()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_avail1, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h_avail2, 0), WAIT_TIMEOUT);

            // Removing pool buffer buf2 unbinds content1 and signals avail2.
            assert_eq!(NtFlipObjectRemovePoolBuffer(h_prod, &buf2), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(h_avail2, 0), WAIT_OBJECT_0);
            assert_eq!(
                NtFlipObjectRemovePoolBuffer(h_prod, &buf2),
                STATUS_INVALID_PARAMETER
            );

            // Composition surface content binds consumer as DWM-bound, rejecting non-DWM consumer open.
            let mut h_surf_ro: HANDLE = null_mut();
            let mut h_surf_rw: HANDLE = null_mut();
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_READ,
                    &mut h_surf_ro
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                composition::NtCreateCompositionSurfaceHandle(
                    0,
                    dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                    &mut h_surf_rw
                ),
                STATUS_SUCCESS
            );
            let surf_ro_val = h_surf_ro as usize as u64;
            let surf_rw_val = h_surf_rw as usize as u64;
            let prop_ro = FlipPropertyItem {
                guid: GUID_FLIP_CONTENT_HCOMPSURF,
                size: 8,
                pad: 0,
                data: (&surf_ro_val as *const u64).cast(),
            };
            let prop_rw = FlipPropertyItem {
                guid: GUID_FLIP_CONTENT_HCOMPSURF,
                size: 8,
                pad: 0,
                data: (&surf_rw_val as *const u64).cast(),
            };
            let content_dwm = 2001u64;
            assert_eq!(
                NtFlipObjectAddContent(h_prod, &content_dwm, 1, (&prop_ro as *const FlipPropertyItem).cast()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtFlipObjectAddContent(h_prod, &content_dwm, 1, (&prop_rw as *const FlipPropertyItem).cast()),
                STATUS_SUCCESS
            );
            let mut h_cons: HANDLE = null_mut();
            let mut h_cons_ev: HANDLE = null_mut();
            assert_eq!(
                NtFlipObjectOpen(h_flip, 0, &mut h_cons, &mut h_cons_ev),
                STATUS_ACCESS_DENIED
            );
            // On DWM-bound FlipManager, binding same buffer again is a no-op and NULL unbinds.
            assert_eq!(
                NtFlipObjectSetContent(h_prod, &content_dwm, &buf1, 0, null()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_avail1, 0), WAIT_TIMEOUT);
            assert_eq!(
                NtFlipObjectSetContent(h_prod, &content_dwm, &buf1, 0, null()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_avail1, 0), WAIT_TIMEOUT);
            assert_eq!(
                NtFlipObjectSetContent(h_prod, &content_dwm, null(), 0, null()),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h_avail1, 0), WAIT_OBJECT_0);
            assert_eq!(NtFlipObjectRemoveContent(h_prod, &content_dwm), STATUS_SUCCESS);

            // Disconnect producer cleans up remaining resources.
            assert_eq!(NtFlipObjectDisconnectEndpoint(h_prod, 1), STATUS_SUCCESS);
            let mut conn = 99u32;
            assert_eq!(NtFlipObjectQueryEndpointConnected(h_flip, 1, &mut conn), STATUS_SUCCESS);
            assert_eq!(conn, 0);

            assert_eq!(CloseHandle(h_surf_ro), TRUE);
            assert_eq!(CloseHandle(h_surf_rw), TRUE);
            assert_eq!(CloseHandle(h_avail1), TRUE);
            assert_eq!(CloseHandle(h_avail2), TRUE);
            assert_eq!(CloseHandle(h_prod_ev), TRUE);
            assert_eq!(CloseHandle(h_prod), TRUE);
            assert_eq!(CloseHandle(h_flip), TRUE);
            assert_eq!(CloseHandle(h_res1), TRUE);
            assert_eq!(CloseHandle(h_res2), TRUE);
            assert_eq!(CloseHandle(h_sync), TRUE);

            let mut dpkt = [0u8; 24];
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res1]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res2]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            assert_eq!(
                kmt::NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(sync_tok).cast()),
                STATUS_SUCCESS
            );
            close_kmt_device(ad, dev);
        }
    }

    #[test]
    fn unaligned_guard_pages_and_error_paths() {
        unsafe {
            let guard_pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!guard_pair.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    guard_pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );
            let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
                as *mut u8;
            assert!(!ro_page.is_null());
            assert_eq!(
                VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            // Guard-straddling and RO outputs return STATUS_ACCESS_VIOLATION without leaking handles.
            assert_eq!(
                NtFlipObjectCreate(null_mut(), guard_pair.add(PAGE_STRIDE - 4).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtFlipObjectCreate(null_mut(), ro_page.cast()),
                STATUS_ACCESS_VIOLATION
            );

            // Unaligned handle creation + open + query.
            let mut raw_h = [0xAAu8; 10];
            assert_eq!(
                NtFlipObjectCreate(null_mut(), raw_h.as_mut_ptr().add(1).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(raw_h[0], 0xAA);
            assert_eq!(raw_h[9], 0xAA);
            let h_flip = u64::from_le_bytes(raw_h[1..9].try_into().unwrap()) as usize as HANDLE;

            let mut raw_ep = [0xBBu8; 10];
            let mut raw_ev = [0xCCu8; 10];
            assert_eq!(
                NtFlipObjectOpen(
                    h_flip,
                    1,
                    raw_ep.as_mut_ptr().add(1).cast(),
                    raw_ev.as_mut_ptr().add(1).cast()
                ),
                STATUS_SUCCESS
            );
            assert_eq!(raw_ep[0], 0xBB);
            assert_eq!(raw_ep[9], 0xBB);
            assert_eq!(raw_ev[0], 0xCC);
            assert_eq!(raw_ev[9], 0xCC);
            let h_prod = u64::from_le_bytes(raw_ep[1..9].try_into().unwrap()) as usize as HANDLE;
            let h_prod_ev = u64::from_le_bytes(raw_ev[1..9].try_into().unwrap()) as usize as HANDLE;

            // Guard-straddling output on Open, QueryEndpointConnected, QueryLostEvent, AddContent.
            let mut tmp_h: HANDLE = null_mut();
            assert_eq!(
                NtFlipObjectOpen(h_flip, 0, guard_pair.add(PAGE_STRIDE - 4).cast(), &mut tmp_h),
                STATUS_ACCESS_VIOLATION
            );
            let mut conn = 99u32;
            assert_eq!(NtFlipObjectQueryEndpointConnected(h_flip, 0, &mut conn), STATUS_SUCCESS);
            assert_eq!(conn, 0);
            assert_eq!(
                NtFlipObjectQueryEndpointConnected(h_flip, 1, guard_pair.add(PAGE_STRIDE - 2).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtFlipObjectQueryLostEvent(h_flip, guard_pair.add(PAGE_STRIDE - 4).cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtFlipObjectAddContent(h_prod, guard_pair.add(PAGE_STRIDE - 4).cast(), 0, null()),
                STATUS_ACCESS_VIOLATION
            );

            // Foreign handle -> STATUS_OBJECT_TYPE_MISMATCH.
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(
                NtFlipObjectQueryEndpointConnected(ev, 0, &mut conn),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(NtFlipObjectQueryLostEvent(ev, &mut tmp_h), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(CloseHandle(ev), TRUE);

            // Integer overflow in property count -> STATUS_INTEGER_OVERFLOW.
            assert_eq!(
                NtFlipObjectAddContent(h_prod, &1u64, 0x1000_0000, ro_page),
                STATUS_INTEGER_OVERFLOW
            );

            assert_eq!(CloseHandle(h_prod_ev), TRUE);
            assert_eq!(CloseHandle(h_prod), TRUE);
            assert_eq!(CloseHandle(h_flip), TRUE);
            assert_eq!(VirtualFree(ro_page.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(guard_pair.cast(), 0, MEM_RELEASE), TRUE);
        }
    }
}
