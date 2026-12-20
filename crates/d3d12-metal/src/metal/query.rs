//! Query heaps.
//!
//! * Timestamps (`TIMESTAMP`, `COPY_QUEUE_TIMESTAMP`):
//!   - Heaps with `count <= MAX_DIRECT_COUNTER_HEAP_ENTRIES` (`4096`, Apple AGX's
//!     per-`MTL4CounterHeap` hardware limit) use a direct `MTL4CounterHeap`:
//!     `EndQuery` writes a GPU timestamp, `ResolveQueryData` resolves into the
//!     destination buffer as u64 ticks of [`timestamp_frequency`].
//!   - Heaps with `count > 4096` (e.g. 1M entries = 8 MiB) or created when the
//!     ~32-heap per-process hardware ceiling is reached use a GPU-resident
//!     backing `MTLBuffer` (`count * 8` bytes) fed by a lazily initialized shared
//!     scratch `MTL4CounterHeap` ring via real Metal 4 `writeTimestamp` +
//!     `resolveCounterHeap`, and `ResolveQueryData` copies the resolved u64
//!     ticks from the backing buffer into the destination buffer.
//! * Occlusion (`OCCLUSION`, supporting `D3D12_QUERY_TYPE_OCCLUSION` and
//!   `D3D12_QUERY_TYPE_BINARY_OCCLUSION`):
//!   - Backed by shared visibility-result `MTLBuffer` chunks (8 bytes per query,
//!     at most `MAX_VIS_CHUNK_ENTRIES` = 32,768 entries / 256 KiB per chunk so
//!     `MTL4RenderCommandEncoder::setVisibilityResultMode:offset:` stays within
//!     Apple AGX's 15-bit hardware slot index limit without wrap-around).
//!   - `BeginQuery` arms the slot with `MTLVisibilityResultMode::Counting` or
//!     `Boolean`; `EndQuery` disarms it (zero-filling 0-draw queries);
//!     `ResolveQueryData` copies u64 sample counts for `OCCLUSION` or normalizes
//!     each u64 slot to strictly `0` or `1` for `BINARY_OCCLUSION`.
//! * Pipeline statistics (`PIPELINE_STATISTICS` = 88 bytes, `PIPELINE_STATISTICS1` = 112 bytes):
//!   - Backed by a GPU-resident `MTLBuffer` (`count * stride` bytes).
//!   - `BeginQuery` arms recording of draw/compute/mesh counters (`IAVertices`,
//!     `IAPrimitives`, `VSInvocations`, `GSInvocations`, `CInvocations`,
//!     `CPrimitives`, `HSInvocations`, `DSInvocations`, `CSInvocations`, and for
//!     `PIPELINE_STATISTICS1`, `ASInvocations` / `MSInvocations`).
//!   - `EndQuery` uploads the accumulated `D3D12_QUERY_DATA_PIPELINE_STATISTICS[1]`
//!     record through the command allocator's upload ring and copies it into the
//!     heap's GPU backing buffer on the command buffer timeline.
//!   - `ResolveQueryData` copies the requested `[start .. start + n)` records
//!     from the backing buffer into the destination buffer with Blit synchronization.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, ffi, msg_send, AnyThread, DefinedClass, Message};
use objc2_foundation::{NSObject, NSRange};
use objc2_metal::*;
use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

pub type MtlCounterHeap = ProtocolObject<dyn MTL4CounterHeap>;

/// Maximum entries per visibility-result `MTLBuffer` chunk (`32,768 * 8 = 256 KiB`).
///
/// Apple AGX hardware truncates `setVisibilityResultMode:offset:` slot indices to
/// 15 bits (`offset < 262_144`), silently wrapping indices `>= 32_768` back into
/// `index % 32_768` with no Metal validation error. Chunking at 32,768 keeps
/// every query index from `0` to millions strictly in bounds.
pub const MAX_VIS_CHUNK_ENTRIES: u32 = 32_768;

/// Maximum entries Apple AGX supports in a single `MTL4CounterHeap`.
pub const MAX_DIRECT_COUNTER_HEAP_ENTRIES: u32 = 4096;

/// Number of entries per scratch `MTL4CounterHeap` in [`TimestampScratchPool`].
pub(crate) const SCRATCH_HEAP_ENTRIES: usize = MAX_DIRECT_COUNTER_HEAP_ENTRIES as usize;

/// Number of exclusively-owned scratch slots leased to a single command list recording.
///
/// Each 4096-entry `MTL4CounterHeap` supplies `64` disjoint leases. A command list
/// flushes and reuses only its own lease when it fills all `64` slots, and keeps the
/// lease pinned to its `CommandAllocator` until `CommandAllocator::reset()` (GPU
/// completion), preventing both recording-time interleaving collisions and in-flight
/// GPU execution races across command lists.
pub const SCRATCH_SLICE_LEN: usize = 64;
const SLICES_PER_HEAP: usize = SCRATCH_HEAP_ENTRIES / SCRATCH_SLICE_LEN;
const _: () = assert!(SCRATCH_HEAP_ENTRIES % SCRATCH_SLICE_LEN == 0);
/// Maximum number of shared scratch `MTL4CounterHeap`s allocated on demand
/// (`4 * 64 = 256` simultaneous in-flight command-list leases while leaving >=20
/// AGX counter heaps free even alongside `passtiming`).
const MAX_SCRATCH_HEAPS: usize = 4;

/// Soft cap on simultaneous direct `MTL4CounterHeap`s allocated by small
/// `QueryHeap(TIMESTAMP)` requests. Apple AGX enforces a ~32-heap per-process
/// ceiling (`passtiming` reserves 8), so capping direct heaps at 16 leaves
/// headroom for [`TimestampScratchPool`] (up to 4 heaps) so overflow and large
/// staged timestamp heaps remain usable even after many small heaps are created.
const MAX_DIRECT_TIMESTAMP_HEAPS: usize = 16;
static LIVE_DIRECT_TIMESTAMP_HEAPS: AtomicUsize = AtomicUsize::new(0);

/// `D3D12_QUERY_HEAP_TYPE`.
pub mod heap_type {
    pub const OCCLUSION: u32 = 0;
    pub const TIMESTAMP: u32 = 1;
    pub const PIPELINE_STATISTICS: u32 = 2;
    pub const COPY_QUEUE_TIMESTAMP: u32 = 5;
    pub const PIPELINE_STATISTICS1: u32 = 7;
}

/// `D3D12_QUERY_TYPE`.
pub mod query_type {
    pub const OCCLUSION: u32 = 0;
    pub const BINARY_OCCLUSION: u32 = 1;
    pub const TIMESTAMP: u32 = 2;
    pub const PIPELINE_STATISTICS: u32 = 3;
    pub const PIPELINE_STATISTICS1: u32 = 10;
}

/// `D3D12_QUERY_DATA_PIPELINE_STATISTICS` (88 bytes = 11 × `u64`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineStatisticsData {
    pub ia_vertices: u64,
    pub ia_primitives: u64,
    pub vs_invocations: u64,
    pub gs_invocations: u64,
    pub gs_primitives: u64,
    pub c_invocations: u64,
    pub c_primitives: u64,
    pub ps_invocations: u64,
    pub hs_invocations: u64,
    pub ds_invocations: u64,
    pub cs_invocations: u64,
}
const _: () = assert!(std::mem::size_of::<PipelineStatisticsData>() == 88);

impl PipelineStatisticsData {
    #[inline]
    pub fn to_bytes(&self) -> [u8; 88] {
        let mut out = [0u8; 88];
        let words = [
            self.ia_vertices,
            self.ia_primitives,
            self.vs_invocations,
            self.gs_invocations,
            self.gs_primitives,
            self.c_invocations,
            self.c_primitives,
            self.ps_invocations,
            self.hs_invocations,
            self.ds_invocations,
            self.cs_invocations,
        ];
        for (i, w) in words.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

/// `D3D12_QUERY_DATA_PIPELINE_STATISTICS1` (112 bytes = 14 × `u64`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineStatisticsData1 {
    pub base: PipelineStatisticsData,
    pub as_invocations: u64,
    pub ms_invocations: u64,
    pub ms_primitives: u64,
}
const _: () = assert!(std::mem::size_of::<PipelineStatisticsData1>() == 112);

impl PipelineStatisticsData1 {
    #[inline]
    pub fn to_bytes(&self) -> [u8; 112] {
        let mut out = [0u8; 112];
        out[..88].copy_from_slice(&self.base.to_bytes());
        out[88..96].copy_from_slice(&self.as_invocations.to_le_bytes());
        out[96..104].copy_from_slice(&self.ms_invocations.to_le_bytes());
        out[104..112].copy_from_slice(&self.ms_primitives.to_le_bytes());
        out
    }
}

/// Error returned by [`QueryHeap::try_new`], separating argument validation
/// (`E_INVALIDARG`) from real Metal allocation failures (`E_OUTOFMEMORY`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryHeapError {
    InvalidArg(String),
    OutOfMemory(String),
}

impl fmt::Display for QueryHeapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArg(s) | Self::OutOfMemory(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for QueryHeapError {}

impl From<QueryHeapError> for String {
    fn from(e: QueryHeapError) -> Self {
        e.to_string()
    }
}

struct ScratchPoolInner {
    heaps: Vec<Retained<MtlCounterHeap>>,
    /// Free `(heap_idx, slice_idx)` pairs available for exclusive lease.
    free_slices: Vec<(u8, u16)>,
}

/// Lazily initialized shared pool of hardware `MTL4CounterHeap` slices feeding
/// large (`count > 4096`) or overflow timestamp query heaps.
///
/// Each active command list recording leases an exclusively-owned `SCRATCH_SLICE_LEN`
/// slice and retains ownership on its `CommandAllocator` until reset/drop, so no
/// other command list can overwrite an unresolved or in-flight scratch slot.
pub(crate) struct TimestampScratchPool {
    inner: Mutex<ScratchPoolInner>,
}
unsafe impl Send for TimestampScratchPool {}
unsafe impl Sync for TimestampScratchPool {}

struct TimestampScratchLeaseInner {
    heap: Retained<MtlCounterHeap>,
    heap_idx: u8,
    slice_idx: u16,
    base_slot: u16,
    pool: &'static TimestampScratchPool,
}
unsafe impl Send for TimestampScratchLeaseInner {}
unsafe impl Sync for TimestampScratchLeaseInner {}

impl Drop for TimestampScratchLeaseInner {
    fn drop(&mut self) {
        self.pool.release_slice(self.heap_idx, self.slice_idx);
    }
}

/// Exclusively-owned `SCRATCH_SLICE_LEN`-slot slice of a hardware `MTL4CounterHeap`.
/// Reference-counted so deferred CPU timestamp resolves keep the slice pinned until
/// completed; automatically returned to [`TimestampScratchPool`] when the last clone drops.
#[derive(Clone)]
pub struct TimestampScratchLease(Arc<TimestampScratchLeaseInner>);
unsafe impl Send for TimestampScratchLease {}
unsafe impl Sync for TimestampScratchLease {}

impl TimestampScratchLease {
    #[inline]
    pub(crate) fn heap_retained(&self) -> Retained<MtlCounterHeap> {
        self.0.heap.clone()
    }

    #[inline]
    pub(crate) fn heap_ptr(&self) -> usize {
        Retained::as_ptr(&self.0.heap) as usize
    }

    #[inline]
    pub(crate) fn base_slot(&self) -> usize {
        self.0.base_slot as usize
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        SCRATCH_SLICE_LEN
    }

    #[inline]
    pub(crate) fn downgrade(&self) -> WeakTimestampScratchLease {
        WeakTimestampScratchLease(Arc::downgrade(&self.0))
    }

    #[cfg(test)]
    pub(crate) fn id(&self) -> (u8, u16) {
        (self.0.heap_idx, self.0.slice_idx)
    }
}

/// Non-owning handle to a [`TimestampScratchLease`] stored inside a closed
/// `MTL4CommandBuffer`'s ObjC association so idle/spare/unreset command buffers
/// cannot keep scratch slices pinned past `CommandAllocator::reset()`. Upgraded
/// to a strong [`TimestampScratchLease`] when the queue actually commits the CB.
#[derive(Clone)]
pub(crate) struct WeakTimestampScratchLease(Weak<TimestampScratchLeaseInner>);
unsafe impl Send for WeakTimestampScratchLease {}
unsafe impl Sync for WeakTimestampScratchLease {}

impl WeakTimestampScratchLease {
    #[inline]
    pub(crate) fn upgrade(&self) -> Option<TimestampScratchLease> {
        self.0.upgrade().map(TimestampScratchLease)
    }
}

impl TimestampScratchPool {
    fn new() -> Self {
        Self {
            inner: Mutex::new(ScratchPoolInner {
                heaps: Vec::new(),
                free_slices: Vec::new(),
            }),
        }
    }

    fn alloc_counter_heap(heap_idx: usize) -> Result<Retained<MtlCounterHeap>, String> {
        let d = super::device().ok_or_else(|| "no Metal 4 device".to_string())?;
        let entry = d.dev.sizeOfCounterHeapEntry(MTL4CounterHeapType::Timestamp);
        if entry != 8 {
            return Err(format!("timestamp heap entries are {entry} bytes, expected 8"));
        }
        let desc = MTL4CounterHeapDescriptor::new();
        desc.setType(MTL4CounterHeapType::Timestamp);
        unsafe { desc.setCount(SCRATCH_HEAP_ENTRIES) };
        let h = d
            .dev
            .newCounterHeapWithDescriptor_error(&desc)
            .map_err(|e| format!("newCounterHeap(timestamp scratch {heap_idx}, {SCRATCH_HEAP_ENTRIES}): {e}"))?;
        h.setLabel(Some(&objc2_foundation::NSString::from_str(&format!(
            "port timestamp scratch {heap_idx}"
        ))));
        Ok(h)
    }

    /// Ensure at least one hardware scratch `MTL4CounterHeap` is initialized.
    ///
    /// Unlike `OnceLock<Result<..>>`, transient allocation failures are never
    /// cached: if AGX's counter-heap budget is temporarily exhausted and later
    /// freed, subsequent calls retry cleanly and succeed.
    pub(crate) fn ensure_ready(&self) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !g.heaps.is_empty() {
            return Ok(());
        }
        let h0 = Self::alloc_counter_heap(0)?;
        g.heaps.push(h0);
        g.free_slices.reserve(SLICES_PER_HEAP);
        for s in (0..SLICES_PER_HEAP).rev() {
            g.free_slices.push((0, s as u16));
        }
        Ok(())
    }

    /// Lease an exclusively-owned `SCRATCH_SLICE_LEN`-slot slice, lazily growing the
    /// pool up to `MAX_SCRATCH_HEAPS` if all existing slices are currently checked out.
    pub(crate) fn acquire_lease(&'static self) -> Result<TimestampScratchLease, String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.free_slices.len() < 8 && has_pending_cpu_ts() {
            drop(g);
            drain_ready_cpu_ts_resolves();
            g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        }
        if g.free_slices.is_empty() && g.heaps.len() >= MAX_SCRATCH_HEAPS {
            drop(g);
            super::queue::Queue::flush_all_unwitnessed_cpu_ts();
            drain_ready_cpu_ts_resolves();
            wait_oldest_cpu_ts_batch_briefly();
            g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        }
        if g.free_slices.is_empty() {
            if g.heaps.len() >= MAX_SCRATCH_HEAPS {
                let att = CPU_TS_ATTACHMENTS.load(Ordering::Acquire);
                let pend = PENDING_CPU_TS_COUNT.load(Ordering::Acquire);
                let q0 = {
                    let q = cpu_ts_queue().lock().unwrap_or_else(|e| e.into_inner());
                    q.front().map(|b| (b.ev.signaledValue(), b.val, b.recordings.len()))
                };
                return Err(format!(
                    "timestamp scratch pool exhausted ({} slices across {} heaps all leased by active/in-flight command lists; att={att}, pend={pend}, q0={q0:?})",
                    g.heaps.len() * SLICES_PER_HEAP,
                    g.heaps.len()
                ));
            }
            let next_idx = g.heaps.len();
            let h = Self::alloc_counter_heap(next_idx)?;
            g.heaps.push(h);
            for s in (0..SLICES_PER_HEAP).rev() {
                g.free_slices.push((next_idx as u8, s as u16));
            }
        }
        let (heap_idx, slice_idx) = g.free_slices.pop().unwrap();
        let heap = g.heaps[heap_idx as usize].clone();
        Ok(TimestampScratchLease(Arc::new(TimestampScratchLeaseInner {
            heap,
            heap_idx,
            slice_idx,
            base_slot: (slice_idx as usize * SCRATCH_SLICE_LEN) as u16,
            pool: self,
        })))
    }

    fn release_slice(&self, heap_idx: u8, slice_idx: u16) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.free_slices.push((heap_idx, slice_idx));
    }

    #[cfg(test)]
    fn stats(&self) -> (usize, usize) {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.heaps.len(), g.free_slices.len())
    }
}

pub(crate) fn timestamp_scratch_pool() -> &'static TimestampScratchPool {
    static POOL: OnceLock<TimestampScratchPool> = OnceLock::new();
    POOL.get_or_init(TimestampScratchPool::new)
}

/// One staged GPU timestamp waiting to be resolved from this command list's
/// exclusively-leased scratch `MTL4CounterHeap` slice into its `QueryHeap`'s
/// backing `MTLBuffer`.
pub(crate) struct PendingStagedTimestamp {
    pub scratch_slot: u16,
    pub query_index: u32,
    pub lease: TimestampScratchLease,
    pub heap_cpu_ts_backing: Arc<AtomicBool>,
    /// Retains the destination backing buffer until the resolve is encoded.
    pub _dst_buf: Retained<super::resource::MtlBuffer>,
    pub dst_gpu_va: u64,
}

/// `PORT_CPU_TS_RESOLVE`: resolve same-list staged `TIMESTAMP` queries targeting
/// `D3D12_HEAP_TYPE_READBACK` buffers on the CPU via the public
/// `MTL4CounterHeap::resolveCounterRange:` API once the queue's GPU witness event
/// completes, avoiding Apple AGX's high-latency GPU `resolveCounterHeap` + Blit
/// barrier/copy sequence. Default **on** (`0` forces GPU resolve).
pub fn cpu_ts_resolve_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PORT_CPU_TS_RESOLVE").is_none_or(|v| v != "0"))
}

/// One staged timestamp entry scheduled for CPU `resolveCounterRange:` after the
/// recording command buffer completes on the GPU.
pub(crate) struct CpuTsResolve {
    pub lease: TimestampScratchLease,
    pub scratch_slot: u16,
    pub backing_buf: Retained<super::resource::MtlBuffer>,
    pub backing_off: usize,
    pub dst_buf: Retained<super::resource::MtlBuffer>,
    pub dst_off: usize,
    /// When true, also copy the resolved 8-byte tick into `backing_buf[backing_off]`
    /// so later cross-list resolves of the same query slot observe it.
    pub write_backing: bool,
}
unsafe impl Send for CpuTsResolve {}
unsafe impl Sync for CpuTsResolve {}

/// Attached (weak-lease) entry stored on a closed `MTL4CommandBuffer` so the CB
/// association never extends a scratch slice's lifetime past `CommandAllocator::reset()`.
pub(crate) struct AttachedCpuTsResolve {
    lease: WeakTimestampScratchLease,
    scratch_slot: u16,
    backing_buf: Retained<super::resource::MtlBuffer>,
    backing_off: usize,
    dst_buf: Retained<super::resource::MtlBuffer>,
    dst_off: usize,
    write_backing: bool,
}
unsafe impl Send for AttachedCpuTsResolve {}
unsafe impl Sync for AttachedCpuTsResolve {}

/// CPU-timestamp metadata attached to a closed `MTL4CommandBuffer` via an
/// Objective-C retaining association (matching `temporal_queue.rs`).
pub(crate) struct CpuTsRecording {
    resolves: Vec<AttachedCpuTsResolve>,
    /// `MTLBuffer` pointers whose in-flight CPU timestamp resolves must complete
    /// and drain before this command buffer is committed (WAW/RAW guard).
    pub drain_bufs: Vec<usize>,
}
unsafe impl Send for CpuTsRecording {}
unsafe impl Sync for CpuTsRecording {}

/// Committed (strong-lease) batch queued while a submitted CB is executing on the GPU.
pub(crate) struct CommittedCpuTsRecording {
    pub resolves: Vec<CpuTsResolve>,
}

impl CpuTsRecording {
    /// Upgrade weak scratch-slice handles to strong [`TimestampScratchLease`]s at
    /// commit time (while `CommandAllocator::ts_scratch_leases` still retains them).
    pub(crate) fn upgrade_for_commit(&self) -> Option<CommittedCpuTsRecording> {
        if self.resolves.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(self.resolves.len());
        for r in &self.resolves {
            if let Some(lease) = r.lease.upgrade() {
                out.push(CpuTsResolve {
                    lease,
                    scratch_slot: r.scratch_slot,
                    backing_buf: r.backing_buf.clone(),
                    backing_off: r.backing_off,
                    dst_buf: r.dst_buf.clone(),
                    dst_off: r.dst_off,
                    write_backing: r.write_backing,
                });
            } else {
                log::warn!(
                    target: "d3d",
                    "skipping deferred CPU timestamp resolve on slot {} after CommandAllocator reset",
                    r.scratch_slot
                );
            }
        }
        (!out.is_empty()).then_some(CommittedCpuTsRecording { resolves: out })
    }
}

static CPU_TS_ATTACHMENTS: AtomicUsize = AtomicUsize::new(0);
static CPU_TS_KEY: u8 = 0;

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PortMetalCpuTsRecording"]
    #[ivars = Arc<CpuTsRecording>]
    struct CpuTsAttachment;
);

impl Drop for CpuTsAttachment {
    fn drop(&mut self) {
        CPU_TS_ATTACHMENTS.fetch_sub(1, Ordering::Release);
    }
}

fn set_cb_cpu_ts(cb: &super::queue::MtlCommandBuffer, obj: *mut AnyObject) {
    unsafe {
        ffi::objc_setAssociatedObject(
            (cb as *const super::queue::MtlCommandBuffer).cast_mut().cast(),
            (&raw const CPU_TS_KEY).cast(),
            obj,
            ffi::OBJC_ASSOCIATION_RETAIN,
        );
    }
}

#[inline]
pub(crate) fn has_cb_cpu_ts_attachments() -> bool {
    CPU_TS_ATTACHMENTS.load(Ordering::Acquire) != 0
}

pub(crate) fn attach_cb_cpu_ts(
    cb: &super::queue::MtlCommandBuffer,
    resolves: Vec<CpuTsResolve>,
    drain_bufs: Vec<usize>,
) {
    let weak_resolves = resolves
        .into_iter()
        .map(|r| AttachedCpuTsResolve {
            lease: r.lease.downgrade(),
            scratch_slot: r.scratch_slot,
            backing_buf: r.backing_buf,
            backing_off: r.backing_off,
            dst_buf: r.dst_buf,
            dst_off: r.dst_off,
            write_backing: r.write_backing,
        })
        .collect();
    let rec = Arc::new(CpuTsRecording { resolves: weak_resolves, drain_bufs });
    let obj = CpuTsAttachment::alloc().set_ivars(rec);
    let obj: Retained<CpuTsAttachment> = unsafe { msg_send![super(obj), init] };
    CPU_TS_ATTACHMENTS.fetch_add(1, Ordering::Release);
    set_cb_cpu_ts(cb, Retained::as_ptr(&obj).cast_mut().cast());
}

#[inline]
pub(crate) fn clear_cb_cpu_ts(cb: &super::queue::MtlCommandBuffer) {
    if CPU_TS_ATTACHMENTS.load(Ordering::Acquire) != 0 {
        set_cb_cpu_ts(cb, std::ptr::null_mut());
    }
}

#[inline]
pub(crate) fn cb_cpu_ts_recording(
    cb: &super::queue::MtlCommandBuffer,
) -> Option<Arc<CpuTsRecording>> {
    if CPU_TS_ATTACHMENTS.load(Ordering::Acquire) == 0 {
        return None;
    }
    let att: Option<Retained<CpuTsAttachment>> = unsafe {
        let obj = ffi::objc_getAssociatedObject(
            (cb as *const super::queue::MtlCommandBuffer).cast(),
            (&raw const CPU_TS_KEY).cast(),
        );
        Retained::retain(obj.cast_mut().cast())
    };
    att.map(|a| Arc::clone(a.ivars()))
}

struct WitnessedCpuTsBatch {
    ev: Retained<super::fence::MtlEvent>,
    val: u64,
    recordings: Vec<CommittedCpuTsRecording>,
}
unsafe impl Send for WitnessedCpuTsBatch {}

static PENDING_CPU_TS_COUNT: AtomicUsize = AtomicUsize::new(0);
static CPU_TS_QUEUE: OnceLock<Mutex<VecDeque<WitnessedCpuTsBatch>>> = OnceLock::new();

#[inline]
fn cpu_ts_queue() -> &'static Mutex<VecDeque<WitnessedCpuTsBatch>> {
    CPU_TS_QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

#[inline]
pub(crate) fn has_pending_cpu_ts() -> bool {
    PENDING_CPU_TS_COUNT.load(Ordering::Acquire) != 0
}

pub(crate) fn enqueue_witnessed_cpu_ts(
    ev: Retained<super::fence::MtlEvent>,
    val: u64,
    recordings: Vec<CommittedCpuTsRecording>,
) {
    if recordings.is_empty() {
        return;
    }
    let mut q = cpu_ts_queue().lock().unwrap_or_else(|e| e.into_inner());
    q.push_back(WitnessedCpuTsBatch { ev, val, recordings });
    PENDING_CPU_TS_COUNT.fetch_add(1, Ordering::Release);
}

fn apply_cpu_ts_recording(rec: &CommittedCpuTsRecording) {
    let entries = &rec.resolves;
    let mut i = 0usize;
    while i < entries.len() {
        let first = &entries[i];
        let hp = first.lease.heap_ptr();
        let slot0 = first.scratch_slot as usize;
        let mut run = 1usize;
        while i + run < entries.len() {
            let next = &entries[i + run];
            if next.lease.heap_ptr() == hp && next.scratch_slot as usize == slot0 + run {
                run += 1;
            } else {
                break;
            }
        }
        objc2::rc::autoreleasepool(|_| {
            let resolved = unsafe { first.lease.0.heap.resolveCounterRange(NSRange::new(slot0, run)) };
            let bytes_opt = resolved.as_deref().map(|d| d.to_vec());
            let raw = match bytes_opt.as_deref() {
                Some(b) if b.len() == run * 8 => b,
                _ => {
                    log::warn!(
                        target: "d3d",
                        "resolveCounterRange({slot0}..{}) returned incomplete data for deferred CPU timestamp resolve",
                        slot0 + run
                    );
                    &[]
                }
            };
            let zero = [0u8; 8];
            for k in 0..run {
                let e = &entries[i + k];
                let src = if raw.len() == run * 8 { &raw[k * 8..(k + 1) * 8] } else { &zero };
                unsafe {
                    if e.write_backing {
                        let bp = e.backing_buf.contents().as_ptr().cast::<u8>().add(e.backing_off);
                        std::ptr::copy_nonoverlapping(src.as_ptr(), bp, 8);
                    }
                    let dp = e.dst_buf.contents().as_ptr().cast::<u8>().add(e.dst_off);
                    std::ptr::copy_nonoverlapping(src.as_ptr(), dp, 8);
                }
            }
        });
        i += run;
    }
}

fn recording_touches_any(rec: &CommittedCpuTsRecording, bufs: &[usize]) -> bool {
    rec.resolves.iter().any(|e| {
        let dp = Retained::as_ptr(&e.dst_buf) as usize;
        bufs.contains(&dp)
            || (e.write_backing && bufs.contains(&(Retained::as_ptr(&e.backing_buf) as usize)))
    })
}

fn push_blocked_bufs(rec: &CommittedCpuTsRecording, blocked: &mut Vec<usize>) {
    for e in &rec.resolves {
        let dp = Retained::as_ptr(&e.dst_buf) as usize;
        if !blocked.contains(&dp) {
            blocked.push(dp);
        }
        if e.write_backing {
            let bp = Retained::as_ptr(&e.backing_buf) as usize;
            if !blocked.contains(&bp) {
                blocked.push(bp);
            }
        }
    }
}

/// Resolve every queued CPU timestamp batch whose GPU witness event has reached
/// its target value (preserving submission order for any overlapping buffers).
/// Runs resolution under `CPU_TS_QUEUE` so concurrent callers cannot observe a
/// completed fence before the resolved bytes are written, and drops completed
/// leases outside the lock to avoid lock-order inversion with `TimestampScratchPool`.
#[inline]
pub(crate) fn drain_ready_cpu_ts_resolves() {
    if PENDING_CPU_TS_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    drain_ready_cpu_ts_resolves_slow();
}

fn drain_ready_cpu_ts_resolves_slow() {
    let mut to_drop: Vec<WitnessedCpuTsBatch> = Vec::new();
    {
        let mut q = cpu_ts_queue().lock().unwrap_or_else(|e| e.into_inner());
        let mut blocked: Vec<usize> = Vec::new();
        let mut i = 0usize;
        while i < q.len() {
            let ready = q[i].ev.signaledValue() >= q[i].val;
            let unblocked = ready
                && (blocked.is_empty()
                    || !q[i].recordings.iter().any(|r| recording_touches_any(r, &blocked)));
            if unblocked {
                let batch = q.remove(i).unwrap();
                for rec in &batch.recordings {
                    apply_cpu_ts_recording(rec);
                }
                to_drop.push(batch);
                PENDING_CPU_TS_COUNT.fetch_sub(1, Ordering::Release);
            } else {
                for rec in &q[i].recordings {
                    push_blocked_bufs(rec, &mut blocked);
                }
                i += 1;
            }
        }
    }
    drop(to_drop);
}

/// Wait briefly for the oldest in-flight CPU timestamp batch when all scratch
/// heaps are momentarily exhausted, then drain any completed batches.
fn wait_oldest_cpu_ts_batch_briefly() {
    if !has_pending_cpu_ts() {
        return;
    }
    let front = {
        let q = cpu_ts_queue().lock().unwrap_or_else(|e| e.into_inner());
        q.front().map(|b| (b.ev.clone(), b.val))
    };
    if let Some((ev, val)) = front {
        let _ = ev.waitUntilSignaledValue_timeoutMS(val, 200);
        drain_ready_cpu_ts_resolves();
    }
}

/// Wait for and drain every in-flight deferred CPU timestamp batch targeting any
/// `MTLBuffer` pointer in `bufs` (used only before committing a conflicting GPU
/// write to a `READBACK` buffer or GPU read/write of a timestamp backing buffer).
pub(crate) fn wait_and_drain_cpu_ts_for_bufs(bufs: &[usize]) {
    if bufs.is_empty() || !has_pending_cpu_ts() {
        return;
    }
    loop {
        drain_ready_cpu_ts_resolves();
        let wait_on = {
            let q = cpu_ts_queue().lock().unwrap_or_else(|e| e.into_inner());
            q.iter()
                .rev()
                .find(|b| b.recordings.iter().any(|r| recording_touches_any(r, bufs)))
                .map(|b| (b.ev.clone(), b.val))
        };
        let Some((ev, val)) = wait_on else {
            return;
        };
        while !ev.waitUntilSignaledValue_timeoutMS(val, 1000) {
            if ev.signaledValue() >= val {
                break;
            }
        }
    }
}

/// Compute `(chunk_index, local_index)` for an occlusion query slot.
#[inline]
pub fn visibility_chunk_slot(index: u32) -> (usize, u32) {
    ((index / MAX_VIS_CHUNK_ENTRIES) as usize, index % MAX_VIS_CHUNK_ENTRIES)
}

/// Compute the number of visibility-result chunks needed for `count` occlusion queries.
#[inline]
pub fn visibility_chunk_count_for(count: u32) -> usize {
    if count == 0 {
        0
    } else {
        count.div_ceil(MAX_VIS_CHUNK_ENTRIES) as usize
    }
}

pub struct QueryHeap {
    pub ty: u32,
    pub count: u32,
    /// Direct hardware counter heap for small `TIMESTAMP` / `COPY_QUEUE_TIMESTAMP` heaps (`count <= 4096`).
    pub timestamps: Option<Retained<MtlCounterHeap>>,
    /// GPU-resident backing buffer (`count * 8` bytes) for large (`count > 4096`) or overflow
    /// `TIMESTAMP` / `COPY_QUEUE_TIMESTAMP` heaps.
    pub timestamp_buffer: Option<Retained<super::resource::MtlBuffer>>,
    /// True once at least one slot of `timestamp_buffer` has been queued for
    /// deferred CPU `resolveCounterRange:` (gates the rare WAW/RAW drain guard).
    pub(crate) cpu_ts_backing: Arc<AtomicBool>,
    /// Chunked 256 KiB visibility-result buffers for `OCCLUSION` heaps (`<= 32,768` entries each).
    pub visibility_chunks: Vec<Retained<super::resource::MtlBuffer>>,
    /// GPU-resident backing buffer (`count * pipeline_stats_stride` bytes) for
    /// `PIPELINE_STATISTICS` (88 bytes/slot) or `PIPELINE_STATISTICS1` (112 bytes/slot).
    pub pipeline_stats_buffer: Option<Retained<super::resource::MtlBuffer>>,
    /// Byte stride per entry in `pipeline_stats_buffer` (`88`, `112`, or `0`).
    pub pipeline_stats_stride: u32,
}
unsafe impl Send for QueryHeap {}
unsafe impl Sync for QueryHeap {}

/// GPU timestamp ticks per second (`GetTimestampFrequency`).
pub fn timestamp_frequency() -> u64 {
    hardware_timestamp_frequency().unwrap_or(1_000_000_000)
}

/// Measured intervals require the device's actual tick rate.
pub fn hardware_timestamp_frequency() -> Option<u64> {
    super::device()
        .map(|d| d.dev.queryTimestampFrequency())
        .filter(|&f| f != 0)
}

/// Sample both clocks on the same device. The GPU's epoch need not match Mach time.
pub fn hardware_clock_pair() -> Option<(u64, u64, u64)> {
    let device = super::device()?;
    let frequency = device.dev.queryTimestampFrequency();
    let (mut cpu, mut gpu) = (0, 0);
    // SAFETY: distinct, writable MTLTimestamp slots live across the synchronous call.
    unsafe {
        device.dev.sampleTimestamps_gpuTimestamp((&mut cpu).into(), (&mut gpu).into());
    }
    (frequency != 0 && cpu != 0 && gpu != 0).then_some((frequency, gpu, cpu))
}

impl QueryHeap {
    /// Returns `(chunk_buffer, local_index)` for logical occlusion query `index`.
    #[inline]
    pub fn visibility_slot(&self, index: u32) -> Option<(&Retained<super::resource::MtlBuffer>, u32)> {
        if index >= self.count {
            return None;
        }
        let (chunk, local) = visibility_chunk_slot(index);
        self.visibility_chunks.get(chunk).map(|b| (b, local))
    }

    /// True if this timestamp heap uses a GPU-resident backing buffer fed by the
    /// shared scratch `MTL4CounterHeap` ring.
    #[inline]
    pub fn is_staged_timestamp(&self) -> bool {
        self.timestamp_buffer.is_some()
    }

    fn staged_timestamp_ptr(&self, count: usize) -> Result<*mut u8, String> {
        let b = self.timestamp_buffer.as_ref().ok_or("missing timestamp backing")?;
        if b.storageMode() != MTLStorageMode::Shared || b.length() < count * 8 {
            return Err("invalid staged timestamp buffer".into());
        }
        Ok(b.contents().as_ptr().cast())
    }

    /// Invalidate the first `count` timestamps before reusing their slots. Use
    /// a prefix because AGX on M3 Ultra can invalidate from zero even when
    /// `invalidateCounterRange` receives a nonzero location.
    ///
    /// # Safety
    /// The caller must have exclusive CPU and GPU access to the heap and
    /// any staged storage. All prior GPU users must have completed.
    pub unsafe fn invalidate_timestamp_prefix(&mut self, count: u32) -> Result<(), String> {
        if count > self.count {
            return Err("timestamp invalidation exceeds heap".into());
        }
        if count == 0 {
            return Ok(());
        }
        let n = count as usize;
        if let Some(h) = &self.timestamps {
            unsafe { h.invalidateCounterRange(NSRange::new(0, n)) };
        } else {
            if self.cpu_ts_backing.load(Ordering::Acquire) {
                drain_ready_cpu_ts_resolves();
            }
            // Match Metal's invalid result for just the recycled staged slots.
            unsafe { std::ptr::write_bytes(self.staged_timestamp_ptr(n)?, 0, n * 8) };
        }
        Ok(())
    }

    /// Read the first `count` hardware timestamps on the CPU timeline.
    ///
    /// # Safety
    /// All GPU users must have completed. Keep the heap and any staged
    /// storage idle during the read, including writes through CPU aliases.
    pub unsafe fn read_timestamp_prefix(&self, count: u32) -> Result<Vec<u64>, String> {
        if count > self.count {
            return Err("timestamp read exceeds heap".into());
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let n = count as usize;
        let resolved;
        let bytes = if let Some(h) = &self.timestamps {
            resolved = unsafe { h.resolveCounterRange(NSRange::new(0, n)) }
                .ok_or("timestamp heap resolve failed")?
                .to_vec();
            if resolved.len() != n * 8 {
                return Err(format!("incomplete timestamp resolve for {n} slots"));
            }
            resolved.as_slice()
        } else {
            if self.cpu_ts_backing.load(Ordering::Acquire) {
                drain_ready_cpu_ts_resolves();
            }
            // Staged writes resolve into shared storage on the recording list.
            unsafe { std::slice::from_raw_parts(self.staged_timestamp_ptr(n)?, n * 8) }
        };
        Ok(bytes.chunks_exact(8).map(|b| u64::from_ne_bytes(b.try_into().unwrap())).collect())
    }

    /// Create a query heap with distinct validation (`InvalidArg`) vs allocation
    /// (`OutOfMemory`) errors.
    pub fn try_new(ty: u32, count: u32) -> Result<QueryHeap, QueryHeapError> {
        if !matches!(
            ty,
            heap_type::OCCLUSION
                | heap_type::TIMESTAMP
                | heap_type::PIPELINE_STATISTICS
                | heap_type::COPY_QUEUE_TIMESTAMP
                | heap_type::PIPELINE_STATISTICS1
        ) {
            return Err(QueryHeapError::InvalidArg(format!("unsupported query heap type {ty}")));
        }
        if count == 0 {
            return Err(QueryHeapError::InvalidArg("query heap count must be > 0".into()));
        }

        let mut timestamps = None;
        let mut timestamp_buffer = None;
        let mut visibility_chunks = Vec::new();
        let mut pipeline_stats_buffer = None;
        let mut pipeline_stats_stride = 0u32;

        match ty {
            heap_type::TIMESTAMP | heap_type::COPY_QUEUE_TIMESTAMP => {
                let d = super::device()
                    .ok_or_else(|| QueryHeapError::OutOfMemory("no Metal 4 device".into()))?;
                let mut direct_ok = false;
                if count <= MAX_DIRECT_COUNTER_HEAP_ENTRIES {
                    let claimed_direct = {
                        let mut cur = LIVE_DIRECT_TIMESTAMP_HEAPS.load(Ordering::Acquire);
                        loop {
                            if cur >= MAX_DIRECT_TIMESTAMP_HEAPS {
                                break false;
                            }
                            match LIVE_DIRECT_TIMESTAMP_HEAPS.compare_exchange_weak(
                                cur,
                                cur + 1,
                                Ordering::AcqRel,
                                Ordering::Acquire,
                            ) {
                                Ok(_) => break true,
                                Err(next) => cur = next,
                            }
                        }
                    };
                    if claimed_direct {
                        let desc = MTL4CounterHeapDescriptor::new();
                        desc.setType(MTL4CounterHeapType::Timestamp);
                        unsafe { desc.setCount(count as usize) };
                        if let Ok(h) = d.dev.newCounterHeapWithDescriptor_error(&desc) {
                            let entry = d.dev.sizeOfCounterHeapEntry(MTL4CounterHeapType::Timestamp);
                            if entry != 8 {
                                LIVE_DIRECT_TIMESTAMP_HEAPS.fetch_sub(1, Ordering::AcqRel);
                                return Err(QueryHeapError::OutOfMemory(format!(
                                    "timestamp heap entries are {entry} bytes, expected 8"
                                )));
                            }
                            timestamps = Some(h);
                            direct_ok = true;
                        } else {
                            LIVE_DIRECT_TIMESTAMP_HEAPS.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                }
                if !direct_ok {
                    timestamp_scratch_pool()
                        .ensure_ready()
                        .map_err(QueryHeapError::OutOfMemory)?;
                    let total_bytes = (count as u64)
                        .checked_mul(8)
                        .ok_or_else(|| QueryHeapError::OutOfMemory(format!("timestamp heap byte size overflow ({count})")))?;
                    let max_buf = d.dev.maxBufferLength() as u64;
                    if total_bytes > max_buf {
                        return Err(QueryHeapError::OutOfMemory(format!(
                            "timestamp query heap ({total_bytes} bytes) exceeds device maxBufferLength ({max_buf})"
                        )));
                    }
                    let bytes = total_bytes as usize;
                    let b = d
                        .dev
                        .newBufferWithLength_options(
                            bytes,
                            MTLResourceOptions::StorageModeShared
                                | MTLResourceOptions::HazardTrackingModeUntracked,
                        )
                        .ok_or_else(|| {
                            QueryHeapError::OutOfMemory(format!(
                                "newBuffer({bytes}) for a timestamp query heap ({count} entries)"
                            ))
                        })?;
                    unsafe { std::ptr::write_bytes(b.contents().as_ptr() as *mut u8, 0, bytes) };
                    b.setLabel(Some(&objc2_foundation::NSString::from_str("port timestamp queries")));
                    d.add_resident(ProtocolObject::from_ref(&*b));
                    log::debug!(
                        target: "d3d",
                        "CreateQueryHeap(timestamp ty={ty}, count={count}): staged backing buffer ({bytes} bytes)"
                    );
                    timestamp_buffer = Some(b);
                }
            }
            heap_type::OCCLUSION => {
                let d = super::device()
                    .ok_or_else(|| QueryHeapError::OutOfMemory("no Metal 4 device".into()))?;
                let total_bytes = (count as u64)
                    .checked_mul(8)
                    .ok_or_else(|| QueryHeapError::OutOfMemory(format!("occlusion heap byte size overflow ({count})")))?;
                let max_buf = d.dev.maxBufferLength() as u64;
                if total_bytes > max_buf {
                    return Err(QueryHeapError::OutOfMemory(format!(
                        "occlusion query heap ({total_bytes} bytes) exceeds device maxBufferLength ({max_buf})"
                    )));
                }
                let n_chunks = visibility_chunk_count_for(count);
                visibility_chunks.reserve(n_chunks);
                let mut remaining = count;
                while remaining > 0 {
                    let chunk_entries = remaining.min(MAX_VIS_CHUNK_ENTRIES);
                    let bytes = chunk_entries as usize * 8;
                    let b = d
                        .dev
                        .newBufferWithLength_options(
                            bytes,
                            MTLResourceOptions::StorageModeShared
                                | MTLResourceOptions::HazardTrackingModeUntracked,
                        )
                        .ok_or_else(|| {
                            QueryHeapError::OutOfMemory(format!(
                                "newBuffer({bytes}) for an occlusion query heap ({count} entries)"
                            ))
                        })?;
                    unsafe { std::ptr::write_bytes(b.contents().as_ptr() as *mut u8, 0, bytes) };
                    b.setLabel(Some(&objc2_foundation::NSString::from_str("port occlusion queries")));
                    visibility_chunks.push(b);
                    remaining -= chunk_entries;
                }
                for b in &visibility_chunks {
                    d.add_resident(ProtocolObject::from_ref(&**b));
                }
            }
            heap_type::PIPELINE_STATISTICS | heap_type::PIPELINE_STATISTICS1 => {
                let d = super::device()
                    .ok_or_else(|| QueryHeapError::OutOfMemory("no Metal 4 device".into()))?;
                let stride = if ty == heap_type::PIPELINE_STATISTICS1 {
                    std::mem::size_of::<PipelineStatisticsData1>() as u32
                } else {
                    std::mem::size_of::<PipelineStatisticsData>() as u32
                };
                let total_bytes = (count as u64)
                    .checked_mul(stride as u64)
                    .ok_or_else(|| {
                        QueryHeapError::OutOfMemory(format!(
                            "pipeline statistics heap byte size overflow ({count} * {stride})"
                        ))
                    })?;
                let max_buf = d.dev.maxBufferLength() as u64;
                if total_bytes > max_buf {
                    return Err(QueryHeapError::OutOfMemory(format!(
                        "pipeline statistics query heap ({total_bytes} bytes) exceeds device maxBufferLength ({max_buf})"
                    )));
                }
                let bytes = total_bytes as usize;
                let b = d
                    .dev
                    .newBufferWithLength_options(
                        bytes,
                        MTLResourceOptions::StorageModeShared
                            | MTLResourceOptions::HazardTrackingModeUntracked,
                    )
                    .ok_or_else(|| {
                        QueryHeapError::OutOfMemory(format!(
                            "newBuffer({bytes}) for a pipeline statistics query heap ({count} entries)"
                        ))
                    })?;
                unsafe { std::ptr::write_bytes(b.contents().as_ptr() as *mut u8, 0, bytes) };
                b.setLabel(Some(&objc2_foundation::NSString::from_str(
                    "port pipeline statistics queries",
                )));
                d.add_resident(ProtocolObject::from_ref(&*b));
                pipeline_stats_buffer = Some(b);
                pipeline_stats_stride = stride;
            }
            _ => {}
        }

        Ok(QueryHeap {
            ty,
            count,
            timestamps,
            timestamp_buffer,
            cpu_ts_backing: Arc::new(AtomicBool::new(false)),
            visibility_chunks,
            pipeline_stats_buffer,
            pipeline_stats_stride,
        })
    }

    pub fn new(ty: u32, count: u32) -> Result<QueryHeap, String> {
        Self::try_new(ty, count).map_err(Into::into)
    }
}

impl Drop for QueryHeap {
    fn drop(&mut self) {
        if self.timestamps.take().is_some() {
            LIVE_DIRECT_TIMESTAMP_HEAPS.fetch_sub(1, Ordering::AcqRel);
        }
        let Some(d) = super::device() else { return };
        if let Some(b) = &self.timestamp_buffer {
            d.remove_resident(ProtocolObject::from_ref(&**b));
        }
        for b in &self.visibility_chunks {
            d.remove_resident(ProtocolObject::from_ref(&**b));
        }
        if let Some(b) = &self.pipeline_stats_buffer {
            d.remove_resident(ProtocolObject::from_ref(&**b));
        }
    }
}

/// The occlusion query a list is currently counting into.
#[derive(Clone)]
pub struct ActiveOcclusion {
    pub buffer: Retained<super::resource::MtlBuffer>,
    pub index: u32,
    pub binary: bool,
}

/// The pipeline-statistics query a list is currently accumulating into.
#[derive(Clone)]
pub struct ActivePipelineStats {
    pub buffer_ptr: usize,
    pub index: u32,
    pub is_v1: bool,
    pub data: PipelineStatisticsData1,
}

impl super::cmdlist::CommandList {
    /// `BeginQuery(OCCLUSION | BINARY_OCCLUSION)`.
    pub fn begin_occlusion(&mut self, heap: &QueryHeap, index: u32, binary: bool) -> Result<(), String> {
        if heap.visibility_chunks.is_empty() {
            return Err("not an occlusion heap".into());
        }
        let (b, local_index) = heap
            .visibility_slot(index)
            .ok_or_else(|| format!("query index {index} out of range ({})", heap.count))?;
        self.set_occlusion(Some(ActiveOcclusion { buffer: b.clone(), index: local_index, binary }))
    }

    /// `EndQuery(OCCLUSION | BINARY_OCCLUSION)`.
    pub fn end_occlusion(&mut self, heap: &QueryHeap, index: u32) -> Result<(), String> {
        if heap.visibility_chunks.is_empty() {
            return Err("not an occlusion heap".into());
        }
        if index >= heap.count {
            return Err(format!("query index {index} out of range ({})", heap.count));
        }
        self.set_occlusion(None)
    }

    fn resolve_occlusion_inner(
        &mut self,
        heap: &QueryHeap,
        start: u32,
        n: u32,
        dst: &super::resource::Resource,
        offset: u64,
        binary: bool,
    ) -> Result<(), String> {
        if heap.visibility_chunks.is_empty() {
            return Err("not an occlusion heap".into());
        }
        if start.checked_add(n).is_none_or(|e| e > heap.count) {
            return Err(format!("queries {start}+{n} out of range ({})", heap.count));
        }
        let d = dst.buffer().ok_or("resolve destination is not a buffer")?;
        let bytes = (n as u64).checked_mul(8).ok_or("resolve size overflow")?;
        if offset.checked_add(bytes).is_none_or(|e| e > d.length() as u64) {
            return Err("resolve destination too small".into());
        }
        if n == 0 {
            return Ok(());
        }
        let mut cur = start;
        let end = start + n;
        let mut dst_cur = offset;
        while cur < end {
            let (chunk_idx, local_start) = visibility_chunk_slot(cur);
            let take = (end - cur).min(MAX_VIS_CHUNK_ENTRIES - local_start);
            let v = heap.visibility_chunks[chunk_idx].clone();
            if binary {
                self.resolve_binary_after_render(&v, local_start as u64 * 8, dst, dst_cur, take)?;
            } else {
                self.copy_after_render(&v, local_start as u64 * 8, dst, dst_cur, take as u64 * 8)?;
            }
            cur += take;
            dst_cur += take as u64 * 8;
        }
        Ok(())
    }

    /// `ResolveQueryData(OCCLUSION)`: copies u64 sample counts into `dst` at `offset`.
    pub fn resolve_occlusion(
        &mut self,
        heap: &QueryHeap,
        start: u32,
        n: u32,
        dst: &super::resource::Resource,
        offset: u64,
    ) -> Result<(), String> {
        self.resolve_occlusion_inner(heap, start, n, dst, offset, false)
    }

    /// `ResolveQueryData(BINARY_OCCLUSION)`: writes strictly `0u64` or `1u64` per
    /// query into `dst` at `offset` (matching D3D12 binary-occlusion semantics).
    pub fn resolve_binary_occlusion(
        &mut self,
        heap: &QueryHeap,
        start: u32,
        n: u32,
        dst: &super::resource::Resource,
        offset: u64,
    ) -> Result<(), String> {
        self.resolve_occlusion_inner(heap, start, n, dst, offset, true)
    }

    /// `EndQuery(TIMESTAMP)`.
    pub fn write_timestamp(&mut self, heap: &QueryHeap, index: u32) -> Result<(), String> {
        if index >= heap.count {
            return Err(format!("query index {index} out of range ({})", heap.count));
        }
        if let Some(h) = heap.timestamps.as_deref() {
            self.timestamp_into(h, index as usize);
            return Ok(());
        }
        let buf = heap.timestamp_buffer.as_ref().ok_or("not a timestamp heap")?;
        if self.ts_scratch_lease.is_none() {
            let pool = timestamp_scratch_pool();
            self.ts_scratch_lease = Some(pool.acquire_lease()?);
            self.ts_scratch_cursor = 0;
        }
        let cap = self.ts_scratch_lease.as_ref().unwrap().len();
        if self.ts_scratch_cursor >= cap {
            self.flush_staged_timestamps();
        }
        if self.ts_scratch_cursor >= cap {
            // Stage-masked `flush_staged_timestamps` advances `ts_scratch_cursor`
            // monotonically so mid-list flushes never race subsequent writes on the
            // same scratch slots. When a single list fills all `SCRATCH_SLICE_LEN`
            // slots, roll over to a fresh disjoint lease pinned to the allocator; if
            // the pool is exhausted, rewind to 0 and rely on `ts_resolved_slots` in
            // `timestamp_into` to serialize each reused slot after the Blit resolve.
            if let Some(keep) = &self.ts_scratch_keep {
                if let Ok(fresh) = timestamp_scratch_pool().acquire_lease() {
                    if let Some(old) = self.ts_scratch_lease.replace(fresh) {
                        keep.lock().unwrap().push(old);
                    }
                    self.ts_scratch_cursor = 0;
                }
            }
            if self.ts_scratch_cursor >= cap {
                let had_cpu_ts = !self.pending_cpu_ts.is_empty();
                if had_cpu_ts {
                    self.flush_cpu_ts_to_gpu();
                }
                if !super::cmdlist::opts::legacy_barriers()
                    && super::cmdlist::opts::barrier_masks()
                    && (had_cpu_ts || !self.ts_scratch_wrapped)
                {
                    if let Some(lease) = self.ts_scratch_lease.clone() {
                        let base = lease.base_slot();
                        self.mark_ts_resolved_range(lease.heap_ptr(), base, base + cap);
                    }
                }
                self.ts_scratch_wrapped = true;
                self.ts_scratch_cursor = 0;
            }
        }
        let (scratch_lease, scratch_heap, slot) = {
            let lease = self.ts_scratch_lease.as_ref().unwrap();
            let slot = lease.base_slot() + self.ts_scratch_cursor;
            self.ts_scratch_cursor += 1;
            (lease.clone(), lease.heap_retained(), slot)
        };
        self.timestamp_into(&scratch_heap, slot);
        self.pending_staged_ts.push(PendingStagedTimestamp {
            scratch_slot: slot as u16,
            query_index: index,
            lease: scratch_lease,
            heap_cpu_ts_backing: Arc::clone(&heap.cpu_ts_backing),
            _dst_buf: buf.clone(),
            dst_gpu_va: buf.gpuAddress() + index as u64 * 8,
        });
        Ok(())
    }

    /// `ResolveQueryData(TIMESTAMP)`: u64 ticks into `dst` at `offset`.
    pub fn resolve_timestamps(
        &mut self,
        heap: &QueryHeap,
        start: u32,
        n: u32,
        dst: &super::resource::Resource,
        offset: u64,
    ) -> Result<(), String> {
        self.resolve_timestamps_inner(heap, start, n, dst, offset, false)
    }

    /// Variant that keeps the resolve on the GPU Blit timeline (used by
    /// `write_timing_start`, which brackets the resolve with GPU barriers).
    pub(crate) fn resolve_timestamps_gpu(
        &mut self,
        heap: &QueryHeap,
        start: u32,
        n: u32,
        dst: &super::resource::Resource,
        offset: u64,
    ) -> Result<(), String> {
        self.resolve_timestamps_inner(heap, start, n, dst, offset, true)
    }

    fn resolve_timestamps_inner(
        &mut self,
        heap: &QueryHeap,
        start: u32,
        n: u32,
        dst: &super::resource::Resource,
        offset: u64,
        force_gpu: bool,
    ) -> Result<(), String> {
        if heap.timestamps.is_none() && heap.timestamp_buffer.is_none() {
            return Err("not a timestamp heap".into());
        }
        if start.checked_add(n).is_none_or(|e| e > heap.count) {
            return Err(format!("queries {start}+{n} out of range ({})", heap.count));
        }
        let b = dst.buffer().ok_or("resolve destination is not a buffer")?;
        let bytes = (n as u64).checked_mul(8).ok_or("resolve size overflow")?;
        if offset.checked_add(bytes).is_none_or(|e| e > b.length() as u64) {
            return Err("resolve destination too small".into());
        }
        if n == 0 {
            return Ok(());
        }
        if let Some(h) = heap.timestamps.as_deref() {
            self.placed_access(dst);
            self.note_gpu_readback_write(dst);
            let dst_is_readback = dst.heap.Type == crate::types::heap_type::READBACK;
            self.resolve_counters(
                h,
                NSRange::new(start as usize, n as usize),
                MTL4BufferRange { bufferAddress: b.gpuAddress() + offset, length: bytes },
                dst as *const super::resource::Resource as usize,
                dst_is_readback,
            );
            return Ok(());
        }
        let v = heap.timestamp_buffer.as_ref().unwrap().clone();
        let v_ptr = Retained::as_ptr(&v) as usize;
        let dst_is_readback = dst.heap.Type == crate::types::heap_type::READBACK;
        let can_cpu_resolve = !force_gpu
            && dst_is_readback
            && b.storageMode() == MTLStorageMode::Shared
            && !super::cmdlist::opts::legacy_barriers()
            && super::cmdlist::opts::barrier_masks()
            && cpu_ts_resolve_enabled()
            && !self.ts_scratch_wrapped
            && !self.is_predicated()
            && !dst.may_alias_placed()
            && dst.ts_rb_flags.load(Ordering::Acquire) & super::resource::TS_RB_GPU_WRITTEN == 0
            && (!self.pending_staged_ts.is_empty() || !self.pending_cpu_ts.is_empty());
        if can_cpu_resolve {
            let mut matched: Vec<(TimestampScratchLease, u16, u32, bool)> = Vec::with_capacity(n as usize);
            let mut all_found = true;
            for k in 0..n {
                let q = start + k;
                if let Some(p) = self
                    .pending_staged_ts
                    .iter()
                    .rev()
                    .find(|p| Retained::as_ptr(&p._dst_buf) as usize == v_ptr && p.query_index == q)
                {
                    matched.push((p.lease.clone(), p.scratch_slot, q, true));
                } else if let Some(c) = self
                    .pending_cpu_ts
                    .iter()
                    .rev()
                    .find(|c| {
                        c.write_backing
                            && Retained::as_ptr(&c.backing_buf) as usize == v_ptr
                            && c.backing_off == q as usize * 8
                    })
                {
                    matched.push((c.lease.clone(), c.scratch_slot, q, false));
                } else {
                    all_found = false;
                    break;
                }
            }
            if all_found
                && dst
                    .ts_rb_flags
                    .fetch_or(super::resource::TS_RB_CPU_TS_DST, Ordering::SeqCst)
                    & super::resource::TS_RB_GPU_WRITTEN
                    == 0
            {
                heap.cpu_ts_backing.store(true, Ordering::Release);
                let end = start + n;
                self.pending_staged_ts.retain(|p| {
                    !(Retained::as_ptr(&p._dst_buf) as usize == v_ptr
                        && p.query_index >= start
                        && p.query_index < end)
                });
                for (lease, scratch_slot, q, from_staged) in matched {
                    let backing_off = q as usize * 8;
                    if from_staged {
                        for prev in &mut self.pending_cpu_ts {
                            if Retained::as_ptr(&prev.backing_buf) as usize == v_ptr
                                && prev.backing_off == backing_off
                            {
                                prev.write_backing = false;
                            }
                        }
                    }
                    self.pending_cpu_ts.push(CpuTsResolve {
                        lease,
                        scratch_slot,
                        backing_buf: v.clone(),
                        backing_off,
                        dst_buf: b.retain(),
                        dst_off: offset as usize + (q - start) as usize * 8,
                        write_backing: from_staged,
                    });
                }
                return Ok(());
            }
        }
        self.note_gpu_ts_backing_read(heap);
        self.flush_staged_timestamps();
        self.copy_timestamp_buffer(&v, start as u64 * 8, dst, offset, bytes)
    }

    /// `BeginQuery(PIPELINE_STATISTICS | PIPELINE_STATISTICS1)`.
    pub fn begin_pipeline_statistics(
        &mut self,
        heap: &QueryHeap,
        index: u32,
        is_v1: bool,
    ) -> Result<(), String> {
        let buf = heap
            .pipeline_stats_buffer
            .as_ref()
            .ok_or("not a pipeline statistics heap")?;
        let expected_stride = if is_v1 {
            std::mem::size_of::<PipelineStatisticsData1>() as u32
        } else {
            std::mem::size_of::<PipelineStatisticsData>() as u32
        };
        if heap.pipeline_stats_stride != expected_stride {
            return Err(format!(
                "pipeline statistics query type mismatch (heap stride {}, query stride {expected_stride})",
                heap.pipeline_stats_stride
            ));
        }
        if index >= heap.count {
            return Err(format!("query index {index} out of range ({})", heap.count));
        }
        self.pipeline_stats = Some(ActivePipelineStats {
            buffer_ptr: &**buf as *const super::resource::MtlBuffer as usize,
            index,
            is_v1,
            data: PipelineStatisticsData1::default(),
        });
        Ok(())
    }

    /// `EndQuery(PIPELINE_STATISTICS | PIPELINE_STATISTICS1)`.
    pub fn end_pipeline_statistics(
        &mut self,
        heap: &QueryHeap,
        index: u32,
        is_v1: bool,
    ) -> Result<(), String> {
        let buf = heap
            .pipeline_stats_buffer
            .as_ref()
            .ok_or("not a pipeline statistics heap")?
            .clone();
        let expected_stride = if is_v1 {
            std::mem::size_of::<PipelineStatisticsData1>() as u32
        } else {
            std::mem::size_of::<PipelineStatisticsData>() as u32
        };
        if heap.pipeline_stats_stride != expected_stride {
            return Err(format!(
                "pipeline statistics query type mismatch (heap stride {}, query stride {expected_stride})",
                heap.pipeline_stats_stride
            ));
        }
        if index >= heap.count {
            return Err(format!("query index {index} out of range ({})", heap.count));
        }
        let buf_ptr = &*buf as *const super::resource::MtlBuffer as usize;
        let data = match self.pipeline_stats.take() {
            Some(active)
                if active.buffer_ptr == buf_ptr
                    && active.index == index
                    && active.is_v1 == is_v1 =>
            {
                active.data
            }
            Some(other) => {
                // Keep unrelated active query if a mismatched EndQuery was called.
                self.pipeline_stats = Some(other);
                PipelineStatisticsData1::default()
            }
            None => PipelineStatisticsData1::default(),
        };
        let dst_off = (index as u64) * (expected_stride as u64);
        if is_v1 {
            let bytes = data.to_bytes();
            self.write_pipeline_stats_slot(&buf, dst_off, &bytes)
        } else {
            let bytes = data.base.to_bytes();
            self.write_pipeline_stats_slot(&buf, dst_off, &bytes)
        }
    }

    /// `ResolveQueryData(PIPELINE_STATISTICS | PIPELINE_STATISTICS1)`: copies
    /// `n` records (88 or 112 bytes each) into `dst` at `offset`.
    pub fn resolve_pipeline_statistics(
        &mut self,
        heap: &QueryHeap,
        start: u32,
        n: u32,
        dst: &super::resource::Resource,
        offset: u64,
        is_v1: bool,
    ) -> Result<(), String> {
        let buf = heap
            .pipeline_stats_buffer
            .as_ref()
            .ok_or("not a pipeline statistics heap")?
            .clone();
        let expected_stride = if is_v1 {
            std::mem::size_of::<PipelineStatisticsData1>() as u32
        } else {
            std::mem::size_of::<PipelineStatisticsData>() as u32
        };
        if heap.pipeline_stats_stride != expected_stride {
            return Err(format!(
                "pipeline statistics query type mismatch (heap stride {}, query stride {expected_stride})",
                heap.pipeline_stats_stride
            ));
        }
        if start.checked_add(n).is_none_or(|e| e > heap.count) {
            return Err(format!("queries {start}+{n} out of range ({})", heap.count));
        }
        let d = dst.buffer().ok_or("resolve destination is not a buffer")?;
        let stride = expected_stride as u64;
        let bytes = (n as u64)
            .checked_mul(stride)
            .ok_or("resolve size overflow")?;
        if offset.checked_add(bytes).is_none_or(|e| e > d.length() as u64) {
            return Err("resolve destination too small".into());
        }
        if n == 0 {
            return Ok(());
        }
        self.copy_pipeline_stats_buffer(&buf, (start as u64) * stride, dst, offset, bytes)
    }

    #[inline]
    pub(super) fn note_pipeline_stats_draw(&mut self, vertex_count: u32, instance_count: u32) {
        let Some(ps) = &mut self.pipeline_stats else {
            return;
        };
        let verts = (vertex_count as u64).saturating_mul(instance_count as u64);
        let prims = crate::topology::primitive_count(self.gfx.topology, vertex_count)
            .saturating_mul(instance_count as u64);
        ps.data.base.ia_vertices = ps.data.base.ia_vertices.saturating_add(verts);
        ps.data.base.ia_primitives = ps.data.base.ia_primitives.saturating_add(prims);
        ps.data.base.vs_invocations = ps.data.base.vs_invocations.saturating_add(verts);
        if self.gfx.pso.as_ref().is_some_and(|p| p.gs_emu.is_some()) {
            ps.data.base.gs_invocations = ps.data.base.gs_invocations.saturating_add(prims);
        }
        if self.gfx.pso.as_ref().is_some_and(|p| p.tess_emu.is_some()) {
            ps.data.base.hs_invocations = ps.data.base.hs_invocations.saturating_add(prims);
            ps.data.base.ds_invocations = ps.data.base.ds_invocations.saturating_add(prims);
        }
        ps.data.base.c_invocations = ps.data.base.c_invocations.saturating_add(prims);
        ps.data.base.c_primitives = ps.data.base.c_primitives.saturating_add(prims);
    }

    #[inline]
    pub(super) fn note_pipeline_stats_compute(&mut self, x: u32, y: u32, z: u32, tg: [u32; 3]) {
        let Some(ps) = &mut self.pipeline_stats else {
            return;
        };
        let groups = (x as u64)
            .saturating_mul(y as u64)
            .saturating_mul(z as u64);
        let threads = (tg[0].max(1) as u64)
            .saturating_mul(tg[1].max(1) as u64)
            .saturating_mul(tg[2].max(1) as u64);
        ps.data.base.cs_invocations = ps
            .data
            .base
            .cs_invocations
            .saturating_add(groups.saturating_mul(threads));
    }

    #[inline]
    pub(super) fn note_pipeline_stats_mesh(&mut self, x: u32, y: u32, z: u32) {
        let Some(ps) = &mut self.pipeline_stats else {
            return;
        };
        let groups = (x as u64)
            .saturating_mul(y as u64)
            .saturating_mul(z as u64);
        if let Some(m) = &self.gfx.mesh {
            if let Some(ot) = m.object_threads {
                let threads = (ot[0].max(1) as u64)
                    .saturating_mul(ot[1].max(1) as u64)
                    .saturating_mul(ot[2].max(1) as u64);
                ps.data.as_invocations = ps
                    .data
                    .as_invocations
                    .saturating_add(groups.saturating_mul(threads));
            } else {
                let mt = m.mesh_threads;
                let threads = (mt[0].max(1) as u64)
                    .saturating_mul(mt[1].max(1) as u64)
                    .saturating_mul(mt[2].max(1) as u64);
                ps.data.ms_invocations = ps
                    .data
                    .ms_invocations
                    .saturating_add(groups.saturating_mul(threads));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_chunk_mapping_stays_within_15_bit_agx_limit() {
        assert_eq!(visibility_chunk_count_for(0), 0);
        assert_eq!(visibility_chunk_count_for(1), 1);
        assert_eq!(visibility_chunk_count_for(MAX_VIS_CHUNK_ENTRIES), 1);
        assert_eq!(visibility_chunk_count_for(MAX_VIS_CHUNK_ENTRIES + 1), 2);
        assert_eq!(visibility_chunk_count_for(1_048_576), 32);

        assert_eq!(visibility_chunk_slot(0), (0, 0));
        assert_eq!(visibility_chunk_slot(MAX_VIS_CHUNK_ENTRIES - 1), (0, MAX_VIS_CHUNK_ENTRIES - 1));
        assert_eq!(visibility_chunk_slot(MAX_VIS_CHUNK_ENTRIES), (1, 0));
        assert_eq!(visibility_chunk_slot(1_048_575), (31, MAX_VIS_CHUNK_ENTRIES - 1));
    }

    #[test]
    fn query_heap_validation_rejects_zero_count_and_unknown_type() {
        assert!(matches!(
            QueryHeap::try_new(heap_type::OCCLUSION, 0),
            Err(QueryHeapError::InvalidArg(_))
        ));
        assert!(matches!(
            QueryHeap::try_new(heap_type::TIMESTAMP, 0),
            Err(QueryHeapError::InvalidArg(_))
        ));
        assert!(matches!(
            QueryHeap::try_new(99, 16),
            Err(QueryHeapError::InvalidArg(_))
        ));
    }

    #[test]
    fn large_1m_occlusion_and_timestamp_heaps_allocate_and_pipeline_stats_preserved() {
        if super::super::device().is_none() {
            return;
        }
        let occ = QueryHeap::try_new(heap_type::OCCLUSION, 1_048_576)
            .expect("1M occlusion query heap (8 MiB) must succeed");
        assert_eq!(occ.visibility_chunks.len(), 32);
        assert!(occ.timestamps.is_none());
        assert!(occ.timestamp_buffer.is_none());
        let (c0, s0) = occ.visibility_slot(0).unwrap();
        let (c31, s31) = occ.visibility_slot(1_048_575).unwrap();
        assert_eq!(s0, 0);
        assert_eq!(s31, MAX_VIS_CHUNK_ENTRIES - 1);
        assert_ne!(c0.gpuAddress(), c31.gpuAddress());
        assert!(occ.visibility_slot(1_048_576).is_none());

        let ts_small = QueryHeap::try_new(heap_type::TIMESTAMP, 128)
            .expect("small timestamp query heap must keep direct counter-heap path");
        assert!(ts_small.timestamps.is_some());
        assert!(!ts_small.is_staged_timestamp());

        let ts_large = QueryHeap::try_new(heap_type::TIMESTAMP, 1_048_576)
            .expect("1M timestamp query heap (8 MiB) must succeed via staged backing buffer");
        assert!(ts_large.timestamps.is_none());
        assert!(ts_large.is_staged_timestamp());
        assert_eq!(ts_large.timestamp_buffer.as_ref().unwrap().length(), 1_048_576 * 8);

        let ts_copy_large = QueryHeap::try_new(heap_type::COPY_QUEUE_TIMESTAMP, 65_536)
            .expect("large COPY_QUEUE_TIMESTAMP heap must succeed");
        assert!(ts_copy_large.is_staged_timestamp());

        let ps = QueryHeap::try_new(heap_type::PIPELINE_STATISTICS, 64)
            .expect("pipeline statistics heap creation keeps current path");
        assert!(ps.timestamps.is_none());
        assert!(ps.timestamp_buffer.is_none());
        assert!(ps.visibility_chunks.is_empty());
    }

    #[test]
    fn scratch_pool_leases_are_disjoint_grow_on_demand_and_recycle_on_drop() {
        if super::super::device().is_none() {
            return;
        }
        let pool = timestamp_scratch_pool();
        pool.ensure_ready().expect("scratch pool ready");
        // Acquire more leases than a single 4096-entry heap supplies (64 slices) to
        // prove disjointness across lists AND lazy second-heap growth.
        let mut leases = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..(SLICES_PER_HEAP + 10) {
            let l = pool.acquire_lease().expect("lease acquisition");
            assert!(
                seen.insert(l.id()),
                "duplicate scratch slice {:?} leased while still owned",
                l.id()
            );
            assert!(l.base_slot() + l.len() <= SCRATCH_HEAP_ENTRIES);
            leases.push(l);
        }
        let first_id = leases[0].id();
        drop(leases);
        // After dropping all leases, re-acquiring must recycle freed slices cleanly.
        let mut recycled = Vec::new();
        let mut saw_first = false;
        for _ in 0..(SLICES_PER_HEAP + 10) {
            let l = pool.acquire_lease().expect("recycled lease");
            if l.id() == first_id {
                saw_first = true;
            }
            recycled.push(l);
        }
        assert!(saw_first, "dropped lease {:?} must be returned to the pool", first_id);
    }

    #[test]
    fn direct_timestamp_heap_cap_preserves_scratch_headroom_for_overflow_and_large_heaps() {
        if super::super::device().is_none() {
            return;
        }
        // Create 40 small timestamp heaps simultaneously (> AGX's ~32-heap process ceiling).
        // The soft direct cap (16) keeps hardware counter-heap headroom free so overflow
        // small heaps and subsequent 1M staged heaps all succeed cleanly.
        let mut heaps = Vec::new();
        for i in 0..40 {
            heaps.push(
                QueryHeap::try_new(heap_type::TIMESTAMP, 128)
                    .unwrap_or_else(|e| panic!("timestamp heap #{i} must succeed: {e}")),
            );
        }
        let direct_count = heaps.iter().filter(|h| h.timestamps.is_some()).count();
        let staged_count = heaps.iter().filter(|h| h.is_staged_timestamp()).count();
        assert!(
            direct_count <= MAX_DIRECT_TIMESTAMP_HEAPS,
            "direct timestamp heaps ({direct_count}) must not exceed cap ({MAX_DIRECT_TIMESTAMP_HEAPS})"
        );
        assert_eq!(direct_count + staged_count, 40);
        assert!(staged_count >= 40 - MAX_DIRECT_TIMESTAMP_HEAPS);

        // Even while all 40 small heaps are live, a 1M staged timestamp heap must still succeed.
        let big = QueryHeap::try_new(heap_type::TIMESTAMP, 1_048_576)
            .expect("1M staged timestamp heap must succeed while 40 small heaps are live");
        assert!(big.is_staged_timestamp());
        drop(big);
        drop(heaps);
        assert_eq!(LIVE_DIRECT_TIMESTAMP_HEAPS.load(Ordering::Acquire), 0);
    }

    #[test]
    fn scratch_pool_recovers_after_transient_counter_heap_exhaustion() {
        let Some(d) = super::super::device() else { return };
        // Exhaust AGX's remaining hardware counter-heap budget temporarily.
        let mut raw_heaps = Vec::new();
        for _ in 0..64 {
            let desc = MTL4CounterHeapDescriptor::new();
            desc.setType(MTL4CounterHeapType::Timestamp);
            unsafe { desc.setCount(128) };
            match d.dev.newCounterHeapWithDescriptor_error(&desc) {
                Ok(h) => raw_heaps.push(h),
                Err(_) => break,
            }
        }
        assert!(
            !raw_heaps.is_empty(),
            "expected at least one raw MTL4CounterHeap allocation before hitting AGX limit"
        );

        let pool = TimestampScratchPool::new();
        assert!(
            pool.ensure_ready().is_err(),
            "ensure_ready must report an honest error when hardware counter heaps are exhausted"
        );
        assert_eq!(pool.stats(), (0, 0), "failed init must not leave partial pool state");

        // Release the raw heaps; the SAME scratch pool must now recover cleanly instead of
        // remaining permanently stuck in a cached error state.
        drop(raw_heaps);
        pool.ensure_ready()
            .expect("scratch pool must recover once hardware counter-heap capacity is released");
        assert_eq!(pool.stats(), (1, SLICES_PER_HEAP));
    }

    #[test]
    fn staged_readback_timestamp_resolves_on_cpu_and_preserves_fence_waw_and_raw_order() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::encstats as stats;
        use super::super::fence::Fence;
        use super::super::queue::{ListType, Queue};
        use super::super::resource::Resource;
        use crate::types::{heap_type as res_heap, HeapProperties, ResourceDesc};

        if super::super::device().is_none() || !cpu_ts_resolve_enabled() {
            return;
        }
        let mk_buf = |ht: u32, bytes: u64| {
            let desc = ResourceDesc {
                Dimension: 1, // BUFFER
                Alignment: 0,
                Width: bytes,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 0,
                SampleCount: 1,
                SampleQuality: 0,
                Layout: 1, // ROW_MAJOR
                Flags: 0,
            };
            let hp = HeapProperties { Type: ht, ..Default::default() };
            let r = Resource::new_committed_default(&desc, &hp, "ts-test").expect("buf");
            r.register_ptr();
            r
        };
        let q = Queue::new(ListType::Direct, "ts-cpu-test").expect("queue");
        let alloc = CommandAllocator::new(ListType::Direct).expect("alloc");
        let qh = QueryHeap::try_new(heap_type::TIMESTAMP, MAX_DIRECT_COUNTER_HEAP_ENTRIES + 8)
            .expect("staged heap");
        assert!(qh.is_staged_timestamp());

        // 1) Same-list staged write + READBACK resolve must emit 0 GPU `resolveCounterHeap`
        //    calls and 0 `compute_enc` encoders, and become visible as soon as `Fence::wait_cpu`
        //    or `Fence::completed()` reports the guest fence reached (without `wait_idle`).
        let rb = mk_buf(res_heap::READBACK, 64);
        unsafe { std::ptr::write_bytes(rb.buffer().unwrap().contents().as_ptr().cast::<u8>(), 0, 64) };
        let qres0 = stats::c::q_resolve.load(Ordering::Relaxed);
        let cenc0 = stats::c::compute_enc.load(Ordering::Relaxed);
        let mut l = CommandList::new(ListType::Direct).expect("cl");
        l.begin(&alloc).unwrap();
        l.write_timestamp(&qh, 0).unwrap();
        l.write_timestamp(&qh, 1).unwrap();
        l.resolve_timestamps(&qh, 0, 2, &rb, 0).unwrap();
        l.close().unwrap();
        assert_eq!(
            stats::c::q_resolve.load(Ordering::Relaxed) - qres0,
            0,
            "same-list staged READBACK resolve must avoid GPU resolveCounterHeap"
        );
        assert_eq!(
            stats::c::compute_enc.load(Ordering::Relaxed) - cenc0,
            0,
            "same-list staged READBACK resolve must not open a compute/blit encoder"
        );
        let f = Fence::new(0).expect("fence");
        q.submit_d3d_lists(&[&l.cb], Vec::new());
        q.signal(&f, 1);
        assert!(f.wait_cpu(1, 5000), "guest fence must signal");
        let (t0, t1) = unsafe {
            let p = rb.buffer().unwrap().contents().as_ptr().cast::<u64>();
            (std::ptr::read_unaligned(p), std::ptr::read_unaligned(p.add(1)))
        };
        assert!(t0 > 0 && t1 >= t0, "expected valid monotonic GPU timestamps, got ({t0}, {t1})");

        // 2) Cross-list out-of-recording-order submission `[B, A]` writing the same READBACK
        //    offset: A executes second, so A's newer timestamp must win (strict WAW order).
        let ooo = mk_buf(res_heap::READBACK, 64);
        unsafe { std::ptr::write_bytes(ooo.buffer().unwrap().contents().as_ptr().cast::<u8>(), 0, 64) };
        let mut la = CommandList::new(ListType::Direct).expect("la");
        let mut lb = CommandList::new(ListType::Direct).expect("lb");
        la.begin(&alloc).unwrap();
        la.write_timestamp(&qh, 2).unwrap();
        la.resolve_timestamps(&qh, 2, 1, &ooo, 0).unwrap();
        la.resolve_timestamps(&qh, 2, 1, &ooo, 8).unwrap();
        la.close().unwrap();
        lb.begin(&alloc).unwrap();
        lb.write_timestamp(&qh, 3).unwrap();
        lb.resolve_timestamps(&qh, 3, 1, &ooo, 0).unwrap();
        lb.close().unwrap();
        q.submit(&[&lb.cb, &la.cb]);
        q.wait_idle();
        let (winner, ta) = unsafe {
            let p = ooo.buffer().unwrap().contents().as_ptr().cast::<u64>();
            (std::ptr::read_unaligned(p), std::ptr::read_unaligned(p.add(1)))
        };
        assert!(ta > 0 && winner == ta, "second-submitted CB A must win WAW: winner={winner} ta={ta}");

        // 3) Same-batch WAW: CPU-resolved timestamp to `rb2` followed by GPU `copy_buffer`
        //    into `rb2` with sentinel `0xCAFE_BABE_1234_5678` -> GPU copy must win!
        //    Plus RAW: cross-list GPU resolve of slot 4 into a DEFAULT buffer -> RB3 matches CPU TS.
        let rb2 = mk_buf(res_heap::READBACK, 64);
        let up = mk_buf(res_heap::UPLOAD, 64);
        let def = mk_buf(res_heap::DEFAULT, 64);
        let rb3 = mk_buf(res_heap::READBACK, 64);
        let sentinel: u64 = 0xCAFE_BABE_1234_5678;
        unsafe {
            std::ptr::write_unaligned(up.buffer().unwrap().contents().as_ptr().cast::<u64>(), sentinel);
            std::ptr::write_bytes(rb2.buffer().unwrap().contents().as_ptr().cast::<u8>(), 0, 64);
            std::ptr::write_bytes(rb3.buffer().unwrap().contents().as_ptr().cast::<u8>(), 0, 64);
        }
        la.begin(&alloc).unwrap();
        la.write_timestamp(&qh, 4).unwrap();
        la.resolve_timestamps(&qh, 4, 1, &rb2, 0).unwrap();
        la.resolve_timestamps(&qh, 4, 1, &rb2, 8).unwrap();
        la.close().unwrap();
        lb.begin(&alloc).unwrap();
        lb.copy_buffer(&rb2, 0, &up, 0, 8).unwrap();
        lb.resolve_timestamps(&qh, 4, 1, &def, 0).unwrap();
        lb.barrier_list(&[Barrier::Transition(&def as *const Resource as usize, 0x400, 0x800)]);
        lb.copy_buffer(&rb3, 0, &def, 0, 8).unwrap();
        lb.close().unwrap();
        q.submit(&[&la.cb, &lb.cb]);
        q.wait_idle();
        let (v_waw, v_orig, v_raw) = unsafe {
            let p2 = rb2.buffer().unwrap().contents().as_ptr().cast::<u64>();
            let p3 = rb3.buffer().unwrap().contents().as_ptr().cast::<u64>();
            (std::ptr::read_unaligned(p2), std::ptr::read_unaligned(p2.add(1)), std::ptr::read_unaligned(p3))
        };
        assert_eq!(v_waw, sentinel, "later GPU copy_buffer into READBACK must not be clobbered by earlier CPU TS resolve");
        assert!(v_orig > 0 && v_raw == v_orig, "cross-list RAW into DEFAULT must see CPU-resolved backing slot: orig={v_orig} raw={v_raw}");

        alloc.reset();
        let _ = (la, lb, l);

        // 4) Pool-retention regression: 320 distinct closed CommandLists (> 256 scratch
        //    slices across all 4 heaps) kept alive without calling begin() or drop() after
        //    CommandAllocator::reset() must NOT leak or exhaust the scratch pool.
        let many_rb = mk_buf(res_heap::READBACK, 64);
        let many_f = Fence::new(0).expect("many fence");
        let mut kept_lists = Vec::with_capacity(320);
        for i in 1..=320u64 {
            let mut li = CommandList::new(ListType::Direct).expect("li");
            li.begin(&alloc).unwrap();
            li.write_timestamp(&qh, 5).unwrap();
            li.resolve_timestamps(&qh, 5, 1, &many_rb, 0).unwrap();
            li.close().unwrap();
            q.submit_d3d_lists(&[&li.cb], Vec::new());
            q.signal(&many_f, i);
            assert!(many_f.wait_cpu(i, 5000), "frame {i} fence must signal");
            alloc.reset();
            kept_lists.push(li);
        }
        let last_ts = unsafe { std::ptr::read_unaligned(many_rb.buffer().unwrap().contents().as_ptr().cast::<u64>()) };
        assert!(last_ts > 0, "320th kept-alive CommandList must resolve a valid timestamp");
        drop(kept_lists);

        // 5) Same-list overwrite after GPU flush: EndQuery(6) -> Resolve(6, rb, 0) ->
        //    EndQuery(6) -> Resolve(6, def, 0) (flushes staged slot 6 to backing_buf and
        //    clears `write_backing` on the earlier pending_cpu_ts entry) -> Resolve(6, rb, 8).
        //    The second READBACK resolve must observe the newer flushed timestamp, not the
        //    stale earlier pending_cpu_ts entry.
        let ow_rb = mk_buf(res_heap::READBACK, 64);
        let ow_def = mk_buf(res_heap::DEFAULT, 64);
        let ow_def_rb = mk_buf(res_heap::READBACK, 64);
        unsafe {
            std::ptr::write_bytes(ow_rb.buffer().unwrap().contents().as_ptr().cast::<u8>(), 0, 64);
            std::ptr::write_bytes(ow_def_rb.buffer().unwrap().contents().as_ptr().cast::<u8>(), 0, 64);
        }
        let mut lo = CommandList::new(ListType::Direct).expect("lo");
        lo.begin(&alloc).unwrap();
        lo.write_timestamp(&qh, 6).unwrap();
        lo.resolve_timestamps(&qh, 6, 1, &ow_rb, 0).unwrap();
        lo.write_timestamp(&qh, 6).unwrap();
        lo.resolve_timestamps(&qh, 6, 1, &ow_def, 0).unwrap();
        lo.barrier_list(&[Barrier::Transition(&ow_def as *const Resource as usize, 0x400, 0x800)]);
        lo.copy_buffer(&ow_def_rb, 0, &ow_def, 0, 8).unwrap();
        lo.resolve_timestamps(&qh, 6, 1, &ow_rb, 8).unwrap();
        lo.close().unwrap();
        q.submit(&[&lo.cb]);
        q.wait_idle();
        let (first_ts, second_ts, flushed_ts) = unsafe {
            let p = ow_rb.buffer().unwrap().contents().as_ptr().cast::<u64>();
            let pd = ow_def_rb.buffer().unwrap().contents().as_ptr().cast::<u64>();
            (
                std::ptr::read_unaligned(p),
                std::ptr::read_unaligned(p.add(1)),
                std::ptr::read_unaligned(pd),
            )
        };
        assert!(
            first_ts > 0 && flushed_ts >= first_ts && second_ts == flushed_ts,
            "second resolve must match newer flushed timestamp: first={first_ts} second={second_ts} flushed={flushed_ts}"
        );
        alloc.reset();
        drop(lo);
    }
}
