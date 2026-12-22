//! Real Metal 4 execution backend for `d3d12-replay`, backed by `d3d12-metal`.
//!
//! Maps recorded D3D12 object IDs, GPU virtual addresses, and CPU/GPU descriptor
//! handles onto live `d3d12_metal::metal` objects and executes every recorded
//! command on Apple Silicon Metal 4.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use d3d12_metal::layout::PlacedFootprint;
use d3d12_metal::mesh::{MeshDesc, MeshPipeline};
use d3d12_metal::metal::clear::ClearValue;
use d3d12_metal::metal::cmdlist::{AliasingBarrier, Barrier, CommandAllocator, CommandList, CopyBox, CopyLoc, IndirectBuffer, TargetView};
use d3d12_metal::metal::descriptor::{self, heap_kind, resource_heap, sampler_heap, DescriptorHeap};
use d3d12_metal::metal::fence::Fence;
use d3d12_metal::metal::heap::Heap;
use d3d12_metal::metal::indirect::{arg as indirect_arg, ArgumentDesc, IndirectLayout};
use d3d12_metal::metal::pipeline::{ComputePipeline, GraphicsDesc, GraphicsPipeline};
use d3d12_metal::metal::query::{self, QueryHeap};
use d3d12_metal::metal::queue::{ListType, Queue};
use d3d12_metal::metal::resource::Resource;
use d3d12_metal::metal::swapchain::Swapchain;
use d3d12_metal::metal::views::SamplerDesc;
use d3d12_metal::state::{
    self, BlendDesc, DepthStencilDesc, DepthStencilDesc1, DepthStencilDesc2, RasterizerDesc,
    RasterizerDesc1, RasterizerDesc2,
};
use d3d12_metal::trace::{Call, GraphicsPipeline as TraceGfxPso, Record};
use d3d12_metal::types::{
    CommandQueueDesc, DescriptorHeapDesc, HeapDesc, HeapProperties, Rect, ResourceBarrier,
    ResourceDesc, Viewport,
};
use dxil_metal::root_signature::RootSignature;
use dxil_metal::InputElement;
use objc2_metal::MTLTextureUsage;

use crate::golden::{self, FrameImage};
use crate::pod::{self, IndexBufferView, VertexBufferView};
use crate::replay::{Backend, Handled, Objects};

/// Maximum entries allowed by Metal 4's `MTL4CounterHeapDescriptor.count` (4096).
pub(crate) const DEFAULT_MAX_TIMESTAMPS: u32 = 4096;

/// Live descriptor heap paired with its recorded address space for safe handle remapping.
struct LiveDescHeap {
    heap: Arc<DescriptorHeap>,
    rec_cpu_start: u64,
    rec_gpu_start: u64,
    rec_stride: u64,
    /// Owned `TargetView` slots for RTV/DSV heaps (indexed by descriptor slot).
    targets: Vec<TargetView>,
}

impl LiveDescHeap {
    fn cpu_index(&self, rec_cpu: u64) -> Option<usize> {
        if self.rec_cpu_start == 0 || rec_cpu < self.rec_cpu_start {
            return None;
        }
        let delta = rec_cpu - self.rec_cpu_start;
        if self.rec_stride == 0 || !delta.is_multiple_of(self.rec_stride) {
            return None;
        }
        let idx = (delta / self.rec_stride) as usize;
        (idx < self.heap.count as usize).then_some(idx)
    }

    fn gpu_index(&self, rec_gpu: u64) -> Option<u64> {
        if !self.heap.shader_visible || self.rec_gpu_start == 0 || rec_gpu < self.rec_gpu_start {
            return None;
        }
        let delta = rec_gpu - self.rec_gpu_start;
        if self.rec_stride == 0 || !delta.is_multiple_of(self.rec_stride) {
            return None;
        }
        let idx = delta / self.rec_stride;
        (idx < self.heap.count as u64).then_some(idx)
    }

    fn live_cpu_addr(&self, idx: usize) -> usize {
        self.heap.cpu_base + idx * self.heap.descriptor_size() as usize
    }

    fn live_gpu_addr(&self, idx: u64) -> u64 {
        self.heap.gpu_base + idx * self.heap.descriptor_size() as u64
    }

    fn entry_addr(&self, idx: usize, kind: u32) -> Result<usize, String> {
        if idx >= self.heap.count as usize {
            return Err(format!("descriptor slot {idx} out of range ({})", self.heap.count));
        }
        if self.heap.kind != kind || !matches!(kind, heap_kind::CBV_SRV_UAV | heap_kind::SAMPLER) {
            return Err("descriptor heap type mismatch".into());
        }
        Ok(self.live_cpu_addr(idx))
    }
}

#[derive(Clone)]
enum LivePso {
    Graphics(Arc<GraphicsPipeline>),
    Mesh(Arc<MeshPipeline>),
    Compute(Arc<ComputePipeline>),
}

struct PendingIndirectReloc {
    sig: LiveCmdSig,
    max_count: u32,
    src_res_id: u64,
    src_offset: u64,
    args_len: usize,
    scratch: Arc<Resource>,
}

struct LiveCommandList {
    cl: CommandList,
    alloc_id: u64,
    initial_pso: u64,
    timing: ListTiming,
    /// Indirect argument buffers with embedded GPU VAs that must be refreshed from their
    /// source resource right before `ExecuteCommandLists` so submission-time `WriteResource`
    /// uploads (`tr::sync_uploads`) are reflected in the relocated scratch buffer.
    pending_indirect_relocs: Vec<PendingIndirectReloc>,
    /// Strong references to every `Resource`, `DescriptorHeap`, and `QueryHeap` referenced by
    /// commands recorded on this list (including non-owning `TargetView` and barrier raw pointers,
    /// relocated indirect scratch buffers, and bound heaps), kept alive until `Reset` and moved to
    /// `retired` across `Reset` so `Release` + queue drain can never cause a host or GPU UAF.
    retained_resources: Vec<Arc<Resource>>,
    retained_desc_heaps: Vec<Arc<DescriptorHeap>>,
    retained_query_heaps: Vec<Arc<QueryHeap>>,
}

#[derive(Clone)]
struct LiveCmdSig {
    layout: IndirectLayout,
    /// Byte offsets within each indirect command stride that hold a 64-bit D3D12 GPU virtual
    /// address (VB/IB views and root CBV/SRV/UAV arguments) requiring capture->live remapping.
    va_offsets: Vec<u32>,
}

// The GPU writes are baked into a recording. Disarming the timer or recycling
// its slots must never make such a recording safe to submit again.
#[derive(Clone, Copy)]
enum ListTiming {
    Untimed,
    Started(u32),
    Closed(u32, u32),
    Submitted,
    Expired,
}

impl ListTiming {
    fn begin(&mut self, cl: &mut CommandList, timer: Option<&mut GpuTimer>) -> Result<(), String> {
        *self = Self::Untimed;
        let Some(t) = timer.filter(|t| t.armed && cl.kind != ListType::Bundle) else {
            return Ok(());
        };
        *self = Self::Expired; // A partial recording cannot be submitted.
        let slot = t.alloc_slot()?;
        cl.write_timing_start(&t.heap, slot, &t.openings)?;
        *self = Self::Started(slot);
        Ok(())
    }
}

/// Hardware GPU timestamp state (`MTL4CounterHeap`) for `--bench` `gpu_busy` timing.
struct GpuTimer {
    armed: bool,
    heap: QueryHeap,
    // Each list resolves its opening slot here before allowing the workload to run.
    // Staged resolves register the Resource by address, so keep it stable.
    openings: Box<Resource>,
    capacity: u32,
    cursor: u32,
    overflowed: bool,
    pairs: Vec<(u32, u32)>,
}

impl GpuTimer {
    fn with_capacity(capacity: u32) -> Result<Self, String> {
        let cap = capacity.clamp(1, DEFAULT_MAX_TIMESTAMPS);
        let mut heap = QueryHeap::new(query::heap_type::TIMESTAMP, cap)?;
        // Fresh allocation, with no CPU or GPU users.
        unsafe { heap.invalidate_timestamp_prefix(cap)? };
        let rb_desc = ResourceDesc {
            Dimension: d3d12_metal::types::dim::BUFFER,
            Width: cap as u64 * 8,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let hp = HeapProperties { Type: d3d12_metal::types::heap_type::READBACK, ..Default::default() };
        let openings = Resource::new_committed(&rb_desc, &hp, MTLTextureUsage::empty(), "replay opening timestamps")
            .map_err(|e| format!("timestamp readback buffer: {e:?}"))?;
        Ok(Self {
            armed: true,
            heap,
            openings: Box::new(openings),
            capacity: cap,
            cursor: 0,
            overflowed: false,
            pairs: Vec::new(),
        })
    }

    fn reset(&mut self) -> Result<(), String> {
        // The caller drained all queues. Recycled slots must not inherit
        // measurements from the previous batch if a write goes missing.
        unsafe { self.heap.invalidate_timestamp_prefix(self.cursor)? };
        self.cursor = 0;
        self.overflowed = false;
        self.pairs.clear();
        Ok(())
    }

    fn remaining(&self) -> u32 {
        self.capacity.saturating_sub(self.cursor)
    }

    fn alloc_slot(&mut self) -> Result<u32, String> {
        if self.cursor < self.capacity {
            let s = self.cursor;
            self.cursor += 1;
            Ok(s)
        } else {
            self.overflowed = true;
            Err(format!(
                "benchmark timestamp heap capacity exhausted ({} slots = {} timed command lists)",
                self.capacity,
                self.capacity / 2
            ))
        }
    }

    // Called only after checked_idle, including retired queues. CPU resolution
    // needs no extra submission and still works if the trace released its queue.
    fn resolve_pairs(&self) -> Result<Vec<(u64, u64)>, String> {
        if self.overflowed {
            return Err(format!(
                "benchmark timestamp heap overflowed ({} slots); timing results would be incomplete",
                self.capacity
            ));
        }
        if self.pairs.is_empty() {
            return Ok(Vec::new());
        }
        // This timer exclusively owns the heap and all writers have drained.
        let ticks = unsafe { self.heap.read_timestamp_prefix(self.cursor)? };
        self.pairs
            .iter()
            .map(|&(s, e)| {
                let bytes = self.openings.shared_slice(u64::from(s) * 8, 8)
                    .and_then(|b| b.try_into().ok())
                    .ok_or("missing opening timestamp")?;
                checked_bench_pair((s, e), u64::from_ne_bytes(bytes), ticks[s as usize], ticks[e as usize])
            })
            .collect()
    }
}

pub(crate) fn checked_bench_pair(
    slots: (u32, u32),
    opening: u64,
    start: u64,
    end: u64,
) -> Result<(u64, u64), String> {
    // Equal valid ticks can describe a sub-tick interval.
    if opening != start || start == 0 || end == u64::MAX || end < start {
        return Err(format!(
            "invalid submitted benchmark timestamps at slots {slots:?}: pre-work resolve={opening}, start={start}, end={end}"
        ));
    }
    Ok((start, end))
}

/// Real Metal 4 execution backend implementing [`Backend`].
pub struct MetalBackend {
    queues: HashMap<u64, Arc<Queue>>,
    primary_queue: Option<u64>,
    allocators: HashMap<u64, CommandAllocator>,
    lists: HashMap<u64, LiveCommandList>,
    desc_heaps: HashMap<u64, LiveDescHeap>,
    heaps: HashMap<u64, Arc<Heap>>,
    resources: HashMap<u64, Arc<Resource>>,
    /// Recorded buffer GPU VA -> live `(resource_id, size_bytes, live_gpu_va)` entries.
    va_map: BTreeMap<u64, Vec<(u64, u64, u64)>>,
    /// Live buffer resource ID -> recorded GPU VA key in `va_map` (for cleanup on `Release`).
    resource_vas: HashMap<u64, u64>,
    root_sigs: HashMap<u64, Arc<RootSignature>>,
    psos: HashMap<u64, LivePso>,
    cmd_sigs: HashMap<u64, LiveCmdSig>,
    fences: HashMap<u64, Arc<Fence>>,
    query_heaps: HashMap<u64, Arc<QueryHeap>>,
    swapchains: HashMap<u64, Swapchain>,
    /// Swapchain ID -> owning command queue ID (for tracking pending GPU work on `Present`).
    swapchain_queues: HashMap<u64, u64>,
    /// Objects released during replay, kept alive until `wait_all_idle()` so GPU command buffers
    /// and non-owning `TargetView` pointers never dangle.
    retired: Vec<Box<dyn Send>>,
    /// Queues released during replay, kept in the synchronization set until drained so
    /// `drain_unblocked_queues()` and `wait_all_idle()` still wait on their submitted GPU work.
    retired_queues: Vec<(u64, Arc<Queue>)>,
    /// A GPU-selected descriptor can fail after CPU admission. Keep the first
    /// diagnostic even across intermediate drains and final queue Release.
    execution_error: Option<String>,
    /// Fences released during replay, kept reachable for `Drop` unblock signaling until drained.
    retired_fences: Vec<(u64, Arc<Fence>)>,
    /// Most recently presented swapchain back buffer (primary target for `--golden`).
    last_presented: Option<Arc<Resource>>,
    /// Most recently bound or cleared RTV resource (fallback target for `--golden` without swapchain).
    last_rtv: Option<Arc<Resource>>,
    /// Optional GPU timestamp timer used by `--bench`.
    gpu_timer: Option<GpuTimer>,
    /// When true, `Present` forces `sync_interval = 0` so headless replay never sleeps 16.6 ms.
    disable_vsync: bool,
    /// Queues that have submitted GPU work (`ExecuteCommandLists`/`Present`) since their last drain.
    queue_busy: HashSet<u64>,
    /// Pending cross-queue `(fence_id, value)` waits enqueued on each queue since its last drain.
    queue_waits: HashMap<u64, Vec<(u64, u64)>>,
    /// Signals recorded on each fence: `(value, producer_queue_id)` where `None` is CPU/initial.
    fence_signals: HashMap<u64, Vec<(u64, Option<u64>)>>,
}

impl MetalBackend {
    pub fn new() -> Result<Self, String> {
        if d3d12_metal::metal::device().is_none() {
            return Err("no Metal 4 device available".into());
        }
        Ok(Self {
            queues: HashMap::new(),
            primary_queue: None,
            allocators: HashMap::new(),
            lists: HashMap::new(),
            desc_heaps: HashMap::new(),
            heaps: HashMap::new(),
            resources: HashMap::new(),
            va_map: BTreeMap::new(),
            resource_vas: HashMap::new(),
            root_sigs: HashMap::new(),
            psos: HashMap::new(),
            cmd_sigs: HashMap::new(),
            fences: HashMap::new(),
            query_heaps: HashMap::new(),
            swapchains: HashMap::new(),
            swapchain_queues: HashMap::new(),
            retired: Vec::new(),
            retired_queues: Vec::new(),
            execution_error: None,
            retired_fences: Vec::new(),
            last_presented: None,
            last_rtv: None,
            gpu_timer: None,
            disable_vsync: true,
            queue_busy: HashSet::new(),
            queue_waits: HashMap::new(),
            fence_signals: HashMap::new(),
        })
    }

    pub fn enable_gpu_timing(&mut self, enable: bool) -> Result<(), String> {
        self.enable_gpu_timing_with_capacity(enable, DEFAULT_MAX_TIMESTAMPS)
    }

    pub(crate) fn enable_gpu_timing_with_capacity(&mut self, enable: bool, capacity: u32) -> Result<(), String> {
        // Keep the original allocation through disarm and rearm. Even closed,
        // unsubmitted lists may still reference it. Capacity is set on creation.
        if let Some(timer) = self.gpu_timer.as_mut() {
            timer.armed = enable;
        } else if enable {
            self.gpu_timer = Some(GpuTimer::with_capacity(capacity)?);
        }
        Ok(())
    }

    fn drain_queue(error: &mut Option<String>, id: u64, q: &Queue) {
        q.wait_idle();
        if let Some(e) = q.take_submission_error() {
            error.get_or_insert_with(|| format!("queue {id:#x} execution failed: {e}"));
        }
    }

    pub fn wait_all_idle(&mut self) {
        for (&id, q) in &self.queues {
            Self::drain_queue(&mut self.execution_error, id, q);
        }
        for (id, q) in &self.retired_queues {
            Self::drain_queue(&mut self.execution_error, *id, q);
        }
        self.queue_busy.clear();
        self.queue_waits.clear();
        self.retired_queues.clear();
        self.retired_fences.clear();
        self.retired.clear();
    }

    fn checked_idle(&mut self) -> Result<(), String> {
        self.wait_all_idle();
        match &self.execution_error {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }

    /// Return IDs of any queues (including wait-only queues without submitted command lists)
    /// currently blocked on fence waits that have not been transitively satisfied by prior
    /// signals (draining them or replacing their fences would deadlock).
    pub fn blocked_queues(&self) -> Vec<u64> {
        let mut blocked: HashSet<u64> = HashSet::new();
        loop {
            let mut changed = false;
            for (&qid, waits) in &self.queue_waits {
                if blocked.contains(&qid) {
                    continue;
                }
                let is_blocked = waits.iter().any(|&(fid, val)| {
                    let satisfied_by_unblocked = self.fence_signals.get(&fid).is_some_and(|sigs| {
                        sigs.iter()
                            .any(|&(sv, prod)| sv >= val && prod.is_none_or(|pq| !blocked.contains(&pq)))
                    });
                    !satisfied_by_unblocked
                });
                if is_blocked {
                    blocked.insert(qid);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut out: Vec<u64> = blocked.into_iter().collect();
        out.sort_unstable();
        out
    }

    /// Drain every busy queue whose enqueued fence waits are already transitively satisfied
    /// by prior signals, avoiding deadlocks on queues waiting for a producer that appears
    /// later in the trace.
    fn drain_unblocked_queues(&mut self) {
        if self.queue_busy.is_empty() && self.retired_queues.is_empty() {
            return;
        }
        let blocked: HashSet<u64> = self.blocked_queues().into_iter().collect();
        let drainable: Vec<u64> = self
            .queue_busy
            .iter()
            .copied()
            .filter(|qid| !blocked.contains(qid))
            .collect();
        for qid in &drainable {
            if let Some(q) = self.queues.get(qid) {
                Self::drain_queue(&mut self.execution_error, *qid, q);
            }
            self.queue_busy.remove(qid);
            self.queue_waits.remove(qid);
        }
        let mut still_retired = Vec::new();
        for (qid, q) in std::mem::take(&mut self.retired_queues) {
            if blocked.contains(&qid) {
                still_retired.push((qid, q));
            } else {
                Self::drain_queue(&mut self.execution_error, qid, &q);
                self.queue_busy.remove(&qid);
                self.queue_waits.remove(&qid);
            }
        }
        self.retired_queues = still_retired;
        if self.queue_busy.is_empty() && self.retired_queues.is_empty() && blocked.is_empty() {
            self.retired_fences.clear();
            self.retired.clear();
        }
    }

    /// Primary Direct queue (or any queue if no Direct queue was created).
    pub fn primary_queue(&self) -> Option<Arc<Queue>> {
        self.primary_queue
            .and_then(|id| self.queues.get(&id).cloned())
            .or_else(|| self.queues.values().next().cloned())
    }

    fn drain_for_timing(&mut self) -> Result<(), String> {
        let blocked = self.blocked_queues();
        if !blocked.is_empty() {
            return Err(format!("cannot access benchmark timestamps with blocked queues {blocked:?}"));
        }
        self.checked_idle()
    }

    /// Recycle timestamp slots only after their writers have completed.
    pub fn reset_gpu_timer(&mut self) -> Result<(), String> {
        if self.gpu_timer.is_none() {
            return Ok(());
        }
        self.drain_for_timing()?;
        self.gpu_timer.as_mut().unwrap().reset()?;
        // Discarded recordings can outlive their slots. Require a new
        // recording before they can be submitted in the next batch.
        for l in self.lists.values_mut() {
            if !matches!(l.timing, ListTiming::Untimed) {
                l.timing = ListTiming::Expired;
            }
        }
        Ok(())
    }

    /// Number of timestamp pairs submitted in the current batch.
    pub fn gpu_timer_pair_count(&self) -> usize {
        self.gpu_timer.as_ref().map_or(0, |t| t.pairs.len())
    }

    /// Number of timestamp slots currently consumed in the active counter heap.
    pub fn gpu_timer_used_slots(&self) -> u32 {
        self.gpu_timer.as_ref().map_or(0, |t| t.cursor)
    }

    /// Number of unused timestamp slots remaining in the active counter heap.
    pub fn gpu_timer_remaining_slots(&self) -> u32 {
        self.gpu_timer.as_ref().map_or(0, |t| t.remaining())
    }

    /// Snapshot each live swapchain's current back-buffer index so repeated benchmark
    /// iterations always target the exact buffer recorded in the looped frame slice.
    pub fn snapshot_swapchain_indices(&self) -> Vec<(u64, usize)> {
        self.swapchains.iter().map(|(&id, sc)| (id, sc.current)).collect()
    }

    /// Snapshot each live fence's completed timeline value so repeated benchmark iterations
    /// restore cross-queue fence timelines instead of reusing already-completed values.
    pub fn snapshot_fence_values(&self) -> Vec<(u64, u64)> {
        self.fences.iter().map(|(&id, f)| (id, f.completed())).collect()
    }

    /// Wait idle, reset allocators, restore swapchain buffer indices and fence timelines,
    /// and optionally reopen lists that were open at the start of a repeated benchmark frame.
    pub fn prepare_bench_iteration(
        &mut self,
        reopen_lists: &[u64],
        swapchain_indices: &[(u64, usize)],
        fence_values: &[(u64, u64)],
    ) -> Result<(), String> {
        self.checked_idle()?;
        for &(id, idx) in swapchain_indices {
            if let Some(sc) = self.swapchains.get_mut(&id) {
                if idx < sc.buffers.len() {
                    sc.current = idx;
                }
            }
        }
        for &(id, val) in fence_values {
            if self.fences.contains_key(&id) {
                let fresh = Fence::new(val).ok_or_else(|| format!("recreate fence {id:#x} at value {val}"))?;
                self.fences.insert(id, Arc::new(fresh));
                self.fence_signals.insert(id, vec![(val, None)]);
            }
        }
        let open_allocs: HashSet<u64> = self
            .lists
            .values()
            .filter(|l| l.cl.is_open())
            .map(|l| l.alloc_id)
            .collect();
        for (&alloc_id, alloc) in &self.allocators {
            if !open_allocs.contains(&alloc_id) {
                alloc.reset();
            }
        }
        for &list_id in reopen_lists {
            let (already_open, alloc_id, init_pso) = {
                let Some(l) = self.lists.get(&list_id) else { continue };
                (l.cl.is_open(), l.alloc_id, l.initial_pso)
            };
            if already_open {
                // Setup left this list open while timing was disarmed (e.g. warmup == 0):
                // arm its opening timestamp now so `Close` records a complete GPU duration pair.
                let l = self.lists.get_mut(&list_id).unwrap();
                if matches!(l.timing, ListTiming::Untimed) {
                    l.timing.begin(&mut l.cl, self.gpu_timer.as_mut())?;
                }
                continue;
            }
            let alloc = self
                .allocators
                .get(&alloc_id)
                .ok_or_else(|| format!("unknown allocator {alloc_id:#x} for list {list_id:#x}"))?;
            let pso = if init_pso != 0 { self.psos.get(&init_pso).cloned() } else { None };
            let l = self.lists.get_mut(&list_id).unwrap();
            l.cl.begin(alloc)?;
            l.timing.begin(&mut l.cl, self.gpu_timer.as_mut())?;
            l.pending_indirect_relocs.clear();
            l.retained_resources.clear();
            l.retained_desc_heaps.clear();
            l.retained_query_heaps.clear();
            if let Some(p) = pso {
                bind_pso(&mut l.cl, p);
            }
        }
        Ok(())
    }

    pub(crate) fn resolved_gpu_timer_pairs(&mut self) -> Result<Vec<(u64, u64)>, String> {
        self.drain_for_timing()?;
        self.gpu_timer.as_ref().ok_or("benchmark GPU timer is unavailable")?.resolve_pairs()
    }

    #[cfg(test)]
    pub(crate) fn invalidate_first_bench_start(&mut self) {
        self.drain_for_timing().unwrap();
        let t = self.gpu_timer.as_mut().unwrap();
        // Stop before the end slot. No GPU access remains after the drain.
        unsafe { t.heap.invalidate_timestamp_prefix(t.pairs[0].0 + 1).unwrap() };
    }

    /// Sum submitted list intervals, including timing synchronization. Lists on
    /// different queues can contribute overlapping time to the sum.
    pub fn resolve_bench_gpu_busy_ms(&mut self, ranges: &[(usize, usize)]) -> Result<Vec<f64>, String> {
        let pairs = self.resolved_gpu_timer_pairs()?;
        let freq = query::hardware_timestamp_frequency().ok_or("benchmark GPU timestamp frequency is unavailable")?;
        ranges
            .iter()
            .map(|&(lo, hi)| {
                let submitted = pairs.get(lo..hi).ok_or("invalid benchmark timestamp pair range")?;
                let ticks: u128 = submitted.iter().map(|&(s, e)| u128::from(e - s)).sum();
                Ok((ticks as f64 / freq as f64) * 1000.0)
            })
            .collect()
    }

    /// Read back the last presented swapchain buffer (or last bound/cleared RTV) as RGB8.
    pub fn capture_frame(&mut self) -> Result<FrameImage, String> {
        let blocked = self.blocked_queues();
        if !blocked.is_empty() {
            return Err(format!(
                "cannot capture frame: queue(s) {blocked:?} remain blocked on unsignaled fence waits"
            ));
        }
        self.checked_idle()?;
        let queue = self.primary_queue().ok_or("no command queue available for frame readback")?;
        let target = self
            .last_presented
            .clone()
            .or_else(|| self.last_rtv.clone())
            .ok_or("no swapchain back buffer or render target was recorded")?;
        golden::readback_texture(&queue, &target)
    }

    /// Look up a live resource by its recorded ID (useful in tests and diagnostics).
    pub fn resource(&self, id: u64) -> Option<&Arc<Resource>> {
        self.resources.get(&id)
    }

    fn register_va(&mut self, res_id: u64, rec_va: u64, res: &Resource) {
        if rec_va != 0 && res.gpu_va != 0 && res.desc.is_buffer() {
            let size = res.desc.Width.max(1);
            self.va_map.entry(rec_va).or_default().push((res_id, size, res.gpu_va));
            self.resource_vas.insert(res_id, rec_va);
        }
    }

    fn unregister_va(&mut self, res_id: u64) {
        if let Some(rec_va) = self.resource_vas.remove(&res_id) {
            if let Some(entries) = self.va_map.get_mut(&rec_va) {
                entries.retain(|&(id, _, _)| id != res_id);
                if entries.is_empty() {
                    self.va_map.remove(&rec_va);
                }
            }
        }
    }

    pub(crate) fn translate_gpu_va(&self, rec_va: u64) -> u64 {
        if rec_va == 0 {
            return 0;
        }
        for (&base, entries) in self.va_map.range(..=rec_va).rev() {
            let off = rec_va - base;
            for &(_, size, live_base) in entries.iter().rev() {
                if off <= size {
                    return live_base + off;
                }
            }
        }
        rec_va
    }

    // A descriptor address must come from a recorded live allocation.
    // Passing the original number through could accidentally name some
    // unrelated buffer in the replay process. Check enclosing ranges too.
    fn descriptor_va(&self, recorded: u64) -> Result<u64, String> {
        if recorded == 0 {
            return Ok(0);
        }
        let mut relocated = None;
        for (&base, entries) in self.va_map.range(..=recorded) {
            let offset = recorded - base;
            for &(_, size, live) in entries {
                if offset < size {
                    let va = live.checked_add(offset).ok_or("descriptor address overflow")?;
                    if relocated.is_some() {
                        return Err(format!("ambiguous recorded descriptor address {recorded:#x}"));
                    }
                    relocated = Some(va);
                }
            }
        }
        relocated.ok_or_else(|| format!("unknown recorded descriptor address {recorded:#x}"))
    }

    /// Copy `src_bytes` into a fresh `UPLOAD` buffer and relocate every 64-bit GPU virtual
    /// address embedded in each indirect command stride so both GPU expansion kernels and
    /// CPU-side VB/IB indirect binding observe live Metal buffer addresses.
    fn build_relocated_indirect_args(
        &self,
        sig: &LiveCmdSig,
        max_count: u32,
        src_bytes: &[u8],
    ) -> Result<Arc<Resource>, String> {
        let len = src_bytes.len();
        let desc = ResourceDesc {
            Dimension: d3d12_metal::types::dim::BUFFER,
            Width: (len as u64).max(16),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let hp = HeapProperties { Type: d3d12_metal::types::heap_type::UPLOAD, ..Default::default() };
        let scratch = Arc::new(
            Resource::new_committed(&desc, &hp, MTLTextureUsage::empty(), "replay relocated indirect args")
                .map_err(|e| format!("relocated indirect args buffer: {e:?}"))?,
        );
        self.write_relocated_indirect_args(&scratch, sig, max_count, src_bytes)?;
        Ok(scratch)
    }

    fn write_relocated_indirect_args(
        &self,
        scratch: &Resource,
        sig: &LiveCmdSig,
        max_count: u32,
        src_bytes: &[u8],
    ) -> Result<(), String> {
        let ptr = scratch
            .cpu_ptr()
            .ok_or("relocated indirect args upload buffer missing CPU pointer")?;
        let mut buf = src_bytes.to_vec();
        let stride = sig.layout.stride as usize;
        for cmd in 0..max_count as usize {
            let base = cmd.saturating_mul(stride);
            for &va_off in &sig.va_offsets {
                let pos = base.saturating_add(va_off as usize);
                if pos + 8 <= buf.len() {
                    let rec_va = u64::from_le_bytes(buf[pos..pos + 8].try_into().unwrap());
                    let live_va = self.translate_gpu_va(rec_va);
                    buf[pos..pos + 8].copy_from_slice(&live_va.to_le_bytes());
                }
            }
        }
        unsafe { std::ptr::copy_nonoverlapping(buf.as_ptr(), ptr, buf.len()) };
        Ok(())
    }

    fn find_cpu_slot(&self, rec_cpu: u64) -> Option<(u64, usize)> {
        if rec_cpu == 0 {
            return None;
        }
        let mut found = self.desc_heaps.iter().filter_map(|(&id, h)| Some((id, h.cpu_index(rec_cpu)?)));
        let slot = found.next()?;
        found.next().is_none().then_some(slot)
    }

    fn clear_handle(&self, recorded: u64) -> Result<usize, String> {
        // A missing CPU slot cannot establish a clear range. In particular,
        // do not turn it into handle zero and fall back to a whole texture.
        let (id, idx) = self.find_cpu_slot(recorded)
            .ok_or_else(|| format!("unknown or ambiguous UAV clear handle {recorded:#x}"))?;
        self.desc_heaps[&id].entry_addr(idx, heap_kind::CBV_SRV_UAV)
    }

    fn translate_gpu_handle(&self, rec_gpu: u64) -> Result<u64, String> {
        if rec_gpu == 0 {
            return Ok(0);
        }
        let mut found = self.desc_heaps.values().filter_map(|h| Some(h.live_gpu_addr(h.gpu_index(rec_gpu)?)));
        let slot = found.next().ok_or_else(|| format!("unknown GPU descriptor handle {rec_gpu:#x}"))?;
        if found.next().is_some() {
            return Err(format!("ambiguous GPU descriptor handle {rec_gpu:#x}"));
        }
        Ok(slot)
    }

    fn resolve_target_view(&self, rec_cpu: u64) -> Result<(TargetView, Option<Arc<Resource>>), String> {
        let (heap_id, idx) = self
            .find_cpu_slot(rec_cpu)
            .ok_or_else(|| format!("unknown RTV/DSV CPU handle {rec_cpu:#x}"))?;
        let h = &self.desc_heaps[&heap_id];
        let tv = *h
            .targets
            .get(idx)
            .ok_or_else(|| format!("target view slot {idx} out of range"))?;
        if tv.resource == 0 {
            return Ok((tv, None));
        }
        let res = self
            .resources
            .values()
            .find(|r| Arc::as_ptr(r) as usize == tv.resource)
            .cloned()
            .ok_or_else(|| {
                format!(
                    "RTV/DSV handle {rec_cpu:#x} references resource pointer {:#x} which is no longer live",
                    tv.resource
                )
            })?;
        Ok((tv, Some(res)))
    }

    fn resolve_root_sig(&self, id: u64, embedded_shader: &[u8]) -> Result<Arc<RootSignature>, String> {
        if id != 0 {
            return self
                .root_sigs
                .get(&id)
                .cloned()
                .ok_or_else(|| format!("unknown root signature {id:#x}"));
        }
        dxil_metal::ShaderPipeline::global()
            .and_then(|p| p.root_signature(embedded_shader))
            .map_err(|e| format!("embedded root signature: {e}"))
    }

    fn prepare_desc_write(&mut self, heap_id: u64, idx: usize, kind: u32) -> Result<usize, String> {
        if self.desc_heaps.get(&heap_id).is_some_and(|h| h.heap.shader_visible) {
            // Captured traces do not record CPU fence waits (`SetEventOnCompletion`), while
            // shader-visible `DescriptorHeap`s live in GPU-visible shared memory bound directly
            // by address. Drain unblocked queues before overwriting a shader-visible slot so
            // prior submissions never observe a later submission's descriptors.
            self.drain_unblocked_queues();
        }
        self.desc_heaps
            .get(&heap_id)
            .ok_or_else(|| format!("unknown descriptor heap {heap_id:#x}"))?
            .entry_addr(idx, kind)
    }

    // Preserve the device's contiguous copies, including movement within
    // CPU staging heaps. Check both complete ranges before touching memory.
    fn copy_descriptors(&mut self, dst: u64, src: u64, count: u64, kind: u32) -> Result<(), String> {
        if count == 0 {
            return Ok(());
        }
        let locate = |addr| {
            let (id, i) = self.find_cpu_slot(addr)
                .ok_or_else(|| format!("unknown or ambiguous descriptor handle {addr:#x}"))?;
            let h = &self.desc_heaps[&id].heap;
            if h.kind != kind || count > u64::from(h.count) - i as u64 {
                return Err("CopyDescriptors range exceeds heap or has wrong type".to_string());
            }
            Ok((id, i))
        };
        let (d, di) = locate(dst)?;
        let (s, si) = locate(src)?;
        let n = count as usize;
        if matches!(kind, heap_kind::RTV | heap_kind::DSV) {
            let copy = self.desc_heaps[&s].targets[si..si + n].to_vec();
            self.desc_heaps.get_mut(&d).unwrap().targets[di..di + n].copy_from_slice(&copy);
            return Ok(());
        }
        let src = self.desc_heaps[&s].entry_addr(si, kind)?;
        let dst = self.prepare_desc_write(d, di, kind)?;
        if kind == heap_kind::SAMPLER {
            unsafe { sampler_heap::copy(dst, src, n) };
        } else {
            unsafe { resource_heap::copy(dst, src, n) };
            // Legacy clear metadata for reference-only runs. Use the same
            // order as memmove when the ranges overlap.
            for i in 0..n {
                let off = (if dst > src { n - 1 - i } else { i }) * descriptor::RESOURCE_DESCRIPTOR_SIZE as usize;
                if let Some((ptr, desc)) = descriptor::uav_at(src + off) {
                    let res = self.resources.values().find(|r| Arc::as_ptr(r) as usize == ptr);
                    descriptor::record_uav(dst + off, res.map(|r| r.as_ref()), desc.as_ref());
                }
            }
        }
        Ok(())
    }

    fn decode_copy_loc_owned(
        resources: &HashMap<u64, Arc<Resource>>,
        blob: &[u8],
    ) -> Result<(Arc<Resource>, Result<u32, PlacedFootprint>), String> {
        if blob.len() < 48 {
            return Err(format!("D3D12_TEXTURE_COPY_LOCATION too short ({} bytes)", blob.len()));
        }
        let res_id = u64::from_le_bytes(blob[0..8].try_into().unwrap());
        let loc_type = u32::from_le_bytes(blob[8..12].try_into().unwrap());
        let res = resources
            .get(&res_id)
            .cloned()
            .ok_or_else(|| format!("CopyTextureRegion unknown resource {res_id:#x}"))?;
        if loc_type == 0 {
            let sub = u32::from_le_bytes(blob[16..20].try_into().unwrap());
            Ok((res, Ok(sub)))
        } else {
            let fp = read_copy::<PlacedFootprint>(&blob[16..48])?;
            Ok((res, Err(fp)))
        }
    }
}

impl Backend for MetalBackend {
    fn name(&self) -> &'static str {
        "metal"
    }

    fn call(&mut self, rec: &Record, _objs: &Objects) -> Result<Handled, String> {
        match &rec.call {
            Call::CreateDevice { .. } => {
                if d3d12_metal::metal::device().is_none() {
                    return Err("no Metal 4 device available".into());
                }
                Ok(Handled::Done)
            }
            Call::CreateCommandQueue { queue, desc, .. } => {
                if self.queues.contains_key(queue) {
                    return Err(format!("CreateCommandQueue: duplicate still-live queue id {queue:#x}"));
                }
                let qd = if desc.len() >= std::mem::size_of::<CommandQueueDesc>() {
                    read_copy::<CommandQueueDesc>(&desc[..std::mem::size_of::<CommandQueueDesc>()])?
                } else {
                    CommandQueueDesc::default()
                };
                let kind = ListType::from_raw(qd.Type).unwrap_or(ListType::Direct);
                let q = Arc::new(
                    Queue::new(kind, &format!("replay queue {queue:#x}"))
                        .ok_or("Queue::new failed")?,
                );
                if kind == ListType::Direct && self.primary_queue.is_none() {
                    self.primary_queue = Some(*queue);
                }
                self.queues.insert(*queue, q);
                Ok(Handled::Done)
            }
            Call::CreateCommandAllocator { allocator, list_type, .. } => {
                if self.allocators.contains_key(allocator) {
                    return Err(format!("CreateCommandAllocator: duplicate still-live allocator id {allocator:#x}"));
                }
                let kind = ListType::from_raw(*list_type).unwrap_or(ListType::Direct);
                let a = CommandAllocator::new(kind).ok_or("CommandAllocator::new failed")?;
                self.allocators.insert(*allocator, a);
                Ok(Handled::Done)
            }
            Call::CreateCommandList { list, list_type, allocator, initial_pso, .. } => {
                if self.lists.contains_key(list) {
                    return Err(format!("CreateCommandList: duplicate still-live list id {list:#x}"));
                }
                let kind = ListType::from_raw(*list_type).unwrap_or(ListType::Direct);
                let mut cl = CommandList::new(kind).ok_or("CommandList::new failed")?;
                let mut timing = ListTiming::Untimed;
                // `ID3D12Device4::CreateCommandList1` captures `allocator == 0` and creates a
                // closed command list that will be opened later by `Reset`.
                if *allocator != 0 {
                    let alloc = self
                        .allocators
                        .get(allocator)
                        .ok_or_else(|| format!("unknown allocator {allocator:#x}"))?;
                    cl.begin(alloc)?;
                    timing.begin(&mut cl, self.gpu_timer.as_mut())?;
                    if *initial_pso != 0 {
                        if let Some(p) = self.psos.get(initial_pso).cloned() {
                            bind_pso(&mut cl, p);
                        }
                    }
                }
                self.lists.insert(
                    *list,
                    LiveCommandList {
                        cl,
                        alloc_id: *allocator,
                        initial_pso: *initial_pso,
                        timing,
                        pending_indirect_relocs: Vec::new(),
                        retained_resources: Vec::new(),
                        retained_desc_heaps: Vec::new(),
                        retained_query_heaps: Vec::new(),
                    },
                );
                Ok(Handled::Done)
            }
            Call::CreateDescriptorHeap { heap, desc, cpu_start, gpu_start, .. } => {
                if self.desc_heaps.contains_key(heap) {
                    return Err(format!("CreateDescriptorHeap: duplicate still-live descriptor heap id {heap:#x}"));
                }
                let d = read_copy::<DescriptorHeapDesc>(desc)?;
                let shader_visible = (d.Flags & 1) != 0;
                let label = format!("replay desc heap {heap:#x}");
                let dh = match d.Type {
                    heap_kind::CBV_SRV_UAV => resource_heap::new(d.NumDescriptors, shader_visible, &label),
                    heap_kind::SAMPLER => sampler_heap::new(d.NumDescriptors, shader_visible, &label),
                    _ => DescriptorHeap::new(d.Type, d.NumDescriptors, shader_visible, &label),
                }?;
                let stride = dh.descriptor_size() as u64;
                let targets = if matches!(d.Type, heap_kind::RTV | heap_kind::DSV) {
                    vec![TargetView::NULL; d.NumDescriptors.max(1) as usize]
                } else {
                    Vec::new()
                };
                self.desc_heaps.insert(
                    *heap,
                    LiveDescHeap {
                        heap: Arc::new(dh),
                        rec_cpu_start: *cpu_start,
                        rec_gpu_start: *gpu_start,
                        rec_stride: stride,
                        targets,
                    },
                );
                Ok(Handled::Done)
            }
            Call::CreateHeap { heap, desc, .. } => {
                if self.heaps.contains_key(heap) {
                    return Err(format!("CreateHeap: duplicate still-live heap id {heap:#x}"));
                }
                let d = read_copy::<HeapDesc>(desc)?;
                let h = Heap::new(&d, &format!("replay heap {heap:#x}"))
                    .map_err(|e| format!("Heap::new: {e:?}"))?;
                self.heaps.insert(*heap, Arc::new(h));
                Ok(Handled::Done)
            }
            Call::CreateCommittedResource { resource, heap_properties, desc, gpu_va, .. } => {
                if self.resources.contains_key(resource) {
                    return Err(format!("CreateCommittedResource: duplicate still-live resource id {resource:#x}"));
                }
                let hp = if heap_properties.len() >= std::mem::size_of::<HeapProperties>() {
                    read_copy::<HeapProperties>(&heap_properties[..std::mem::size_of::<HeapProperties>()])?
                } else if heap_properties.len() >= 4 {
                    HeapProperties {
                        Type: u32::from_le_bytes(heap_properties[0..4].try_into().unwrap()),
                        ..Default::default()
                    }
                } else {
                    HeapProperties { Type: d3d12_metal::types::heap_type::DEFAULT, ..Default::default() }
                };
                let rd = read_copy_prefix::<ResourceDesc>(desc)?;
                let res = Arc::new(
                    Resource::new_committed_default(&rd, &hp, &format!("replay res {resource:#x}"))
                        .map_err(|e| format!("Resource::new_committed: {e:?}"))?,
                );
                self.register_va(*resource, *gpu_va, &res);
                self.resources.insert(*resource, res);
                Ok(Handled::Done)
            }
            Call::CreatePlacedResource { resource, heap, offset, desc, gpu_va, .. } => {
                if self.resources.contains_key(resource) {
                    return Err(format!("CreatePlacedResource: duplicate still-live resource id {resource:#x}"));
                }
                let h = self
                    .heaps
                    .get(heap)
                    .ok_or_else(|| format!("unknown heap {heap:#x}"))?;
                let rd = read_copy_prefix::<ResourceDesc>(desc)?;
                let res = Arc::new(
                    Resource::new_placed_default(h, *offset, &rd, &format!("replay placed {resource:#x}"))
                        .map_err(|e| format!("Resource::new_placed: {e:?}"))?,
                );
                self.register_va(*resource, *gpu_va, &res);
                self.resources.insert(*resource, res);
                Ok(Handled::Done)
            }
            Call::CreateReservedResource { .. } => Ok(Handled::Skipped),
            Call::CreateRootSignature { root_signature, blob, .. } => {
                if self.root_sigs.contains_key(root_signature) {
                    return Err(format!("CreateRootSignature: duplicate still-live root signature id {root_signature:#x}"));
                }
                // Use the same validation and compiler policy as the COM
                // device. A native or cache-only replay may have no converter.
                let rs = dxil_metal::ShaderPipeline::global()
                    .and_then(|p| p.root_signature(blob))
                    .map_err(|e| format!("RootSignature: {e}"))?;
                self.root_sigs.insert(*root_signature, rs);
                Ok(Handled::Done)
            }
            Call::CreateGraphicsPipelineState { pso, desc, .. } => {
                if self.psos.contains_key(pso) {
                    return Err(format!("CreateGraphicsPipelineState: duplicate still-live PSO id {pso:#x}"));
                }
                if desc.hs.is_empty() != desc.ds.is_empty() {
                    return Err(format!("CreateGraphicsPipelineState: mismatched HS/DS on PSO {pso:#x}"));
                }
                let rs = self.resolve_root_sig(desc.root_signature, desc.vs)?;
                let gdesc = decode_graphics_desc(desc)?;
                let gp = if !desc.hs.is_empty() && !desc.ds.is_empty() {
                    let gs = (!desc.gs.is_empty()).then_some(desc.gs);
                    GraphicsPipeline::new_with_tessellation(
                        rs,
                        &gdesc,
                        desc.hs,
                        desc.ds,
                        gs,
                        &format!("replay tess pso {pso:#x}"),
                    )?
                } else if !desc.gs.is_empty() {
                    GraphicsPipeline::new_with_geometry(rs, &gdesc, desc.gs, &format!("replay gs pso {pso:#x}"))?
                } else {
                    GraphicsPipeline::new(rs, &gdesc, &format!("replay gfx pso {pso:#x}"))?
                };
                self.psos.insert(*pso, LivePso::Graphics(Arc::new(gp)));
                Ok(Handled::Done)
            }
            Call::CreateMeshPipelineState { pso, amplification, mesh, desc, .. } => {
                if self.psos.contains_key(pso) {
                    return Err(format!("CreateMeshPipelineState: duplicate still-live PSO id {pso:#x}"));
                }
                let rs = self.resolve_root_sig(desc.root_signature, if !amplification.is_empty() { amplification } else { mesh })?;
                let mdesc = decode_mesh_desc(amplification, mesh, desc)?;
                let mp = MeshPipeline::new(rs, &mdesc, &format!("replay mesh pso {pso:#x}"))?;
                self.psos.insert(*pso, LivePso::Mesh(Arc::new(mp)));
                Ok(Handled::Done)
            }
            Call::CreateComputePipelineState { pso, root_signature, cs, .. } => {
                if self.psos.contains_key(pso) {
                    return Err(format!("CreateComputePipelineState: duplicate still-live PSO id {pso:#x}"));
                }
                let rs = self.resolve_root_sig(*root_signature, cs)?;
                let cp = ComputePipeline::new(rs, cs, &format!("replay cs pso {pso:#x}"))?;
                self.psos.insert(*pso, LivePso::Compute(Arc::new(cp)));
                Ok(Handled::Done)
            }
            Call::CreateStateObject { .. } | Call::AddToStateObject { .. } => Ok(Handled::Skipped),
            Call::CreateCommandSignature { signature, byte_stride, arguments, .. } => {
                if self.cmd_sigs.contains_key(signature) {
                    return Err(format!("CreateCommandSignature: duplicate still-live signature id {signature:#x}"));
                }
                if !arguments.len().is_multiple_of(16) {
                    return Err(format!("CreateCommandSignature arguments {} bytes not multiple of 16", arguments.len()));
                }
                let args: Vec<ArgumentDesc> = arguments
                    .chunks_exact(16)
                    .map(|c| {
                        let ty = u32::from_le_bytes(c[0..4].try_into().unwrap());
                        let u0 = u32::from_le_bytes(c[4..8].try_into().unwrap());
                        let u1 = u32::from_le_bytes(c[8..12].try_into().unwrap());
                        let u2 = u32::from_le_bytes(c[12..16].try_into().unwrap());
                        (ty, [u0, u1, u2])
                    })
                    .collect();
                let layout = IndirectLayout::new(*byte_stride, &args)?;
                let va_offsets = indirect_va_offsets(&args);
                self.cmd_sigs.insert(*signature, LiveCmdSig { layout, va_offsets });
                Ok(Handled::Done)
            }
            Call::CreateFence { fence, initial_value, .. } => {
                if self.fences.contains_key(fence) {
                    return Err(format!("CreateFence: duplicate still-live fence id {fence:#x}"));
                }
                let f = Fence::new(*initial_value).ok_or("Fence::new failed")?;
                self.fences.insert(*fence, Arc::new(f));
                self.fence_signals.insert(*fence, vec![(*initial_value, None)]);
                Ok(Handled::Done)
            }
            Call::CreateQueryHeap { heap, desc, .. } => {
                if self.query_heaps.contains_key(heap) {
                    return Err(format!("CreateQueryHeap: duplicate still-live query heap id {heap:#x}"));
                }
                if desc.len() < 8 {
                    return Err(format!("CreateQueryHeap desc too short ({} bytes)", desc.len()));
                }
                let ty = u32::from_le_bytes(desc[0..4].try_into().unwrap());
                let count = u32::from_le_bytes(desc[4..8].try_into().unwrap());
                let qh = QueryHeap::new(ty, count)?;
                self.query_heaps.insert(*heap, Arc::new(qh));
                Ok(Handled::Done)
            }
            Call::Release { object } => {
                if let Some(r) = self.resources.remove(object) {
                    self.unregister_va(*object);
                    // Deferred drops and closed lists can retain old backing
                    // storage. Only the swapchain can still own a D3D buffer
                    // that the trace may reacquire with GetSwapChainBuffer.
                    if !self.swapchains.values().any(|s| s.buffers.iter().any(|b| Arc::ptr_eq(b, &r))) {
                        r.retire_native_access();
                    }
                    self.retired.push(Box::new(r));
                } else if let Some(h) = self.heaps.remove(object) {
                    self.retired.push(Box::new(h));
                } else if let Some(dh) = self.desc_heaps.remove(object) {
                    dh.heap.retire_native_access();
                    self.retired.push(Box::new(dh));
                } else if let Some(p) = self.psos.remove(object) {
                    self.retired.push(Box::new(p));
                } else if let Some(rs) = self.root_sigs.remove(object) {
                    self.retired.push(Box::new(rs));
                } else if let Some(l) = self.lists.remove(object) {
                    self.retired.push(Box::new(l));
                } else if let Some(a) = self.allocators.remove(object) {
                    self.retired.push(Box::new(a));
                } else if let Some(q) = self.queues.remove(object) {
                    self.retired_queues.push((*object, q));
                } else if let Some(f) = self.fences.remove(object) {
                    self.retired_fences.push((*object, f));
                } else if let Some(qh) = self.query_heaps.remove(object) {
                    self.retired.push(Box::new(qh));
                } else if let Some(sc) = self.swapchains.remove(object) {
                    self.retired.push(Box::new(sc));
                } else {
                    self.cmd_sigs.remove(object);
                }
                Ok(Handled::Done)
            }
            Call::CreateShaderResourceView { resource, desc, dest }
            | Call::CreateUnorderedAccessView { resource, desc, dest, .. } => {
                let (heap_id, idx) = self
                    .find_cpu_slot(*dest)
                    .ok_or_else(|| format!("{} unknown CPU handle {dest:#x}", rec.call.name()))?;
                let dst = self.prepare_desc_write(heap_id, idx, heap_kind::CBV_SRV_UAV)?;
                let (uav, counter) = match &rec.call {
                    Call::CreateUnorderedAccessView { counter, .. } => (true, *counter),
                    _ => (false, 0),
                };
                let resolve = |id: u64| {
                    if id == 0 {
                        Ok(None)
                    } else {
                        self.resources.get(&id).map(|r| Some(r.as_ref()))
                            .ok_or_else(|| format!("{} unknown resource {id:#x}", rec.call.name()))
                    }
                };
                let decode = || {
                    let mut d = desc.map(read_copy_prefix::<[u8; 40]>).transpose()?;
                    if let Some(words) = &mut d {
                        // Acceleration structure SRVs store the GPU address at offset 16.
                        if !uav && u32::from_le_bytes(words[4..8].try_into().unwrap()) == 11 {
                            let va = u64::from_le_bytes(words[16..24].try_into().unwrap());
                            words[16..24].copy_from_slice(&self.descriptor_va(va)?.to_le_bytes());
                        }
                    }
                    Ok::<_, String>((resolve(*resource)?, resolve(counter)?, d))
                };
                // Replay continues collecting diagnostics after a failed call.
                // Never leave a previously valid descriptor at that destination.
                let (r, c, d) = decode().inspect_err(|_| unsafe { resource_heap::failed_view(dst, uav) })?;
                if uav {
                    unsafe { resource_heap::write_uav(dst, r, c.map(|c| (c, 0)), d.as_ref())? };
                } else {
                    unsafe { resource_heap::write_srv(dst, r, d.as_ref())? };
                }
                Ok(Handled::Done)
            }
            Call::CreateRenderTargetView { resource, desc, dest } => {
                let (heap_id, idx) = self
                    .find_cpu_slot(*dest)
                    .ok_or_else(|| format!("CreateRenderTargetView unknown CPU handle {dest:#x}"))?;
                let tv = if *resource == 0 {
                    TargetView::NULL
                } else {
                    let res = self
                        .resources
                        .get(resource)
                        .ok_or_else(|| format!("CreateRenderTargetView unknown resource {resource:#x}"))?;
                    let words = decode_target_words(*desc)?;
                    TargetView::rtv(res, words.as_ref())?
                };
                let h = self.desc_heaps.get_mut(&heap_id).unwrap();
                let slot = h.targets.get_mut(idx).ok_or("RTV slot out of range")?;
                *slot = tv;
                Ok(Handled::Done)
            }
            Call::CreateDepthStencilView { resource, desc, dest } => {
                let (heap_id, idx) = self
                    .find_cpu_slot(*dest)
                    .ok_or_else(|| format!("CreateDepthStencilView unknown CPU handle {dest:#x}"))?;
                let tv = if *resource == 0 {
                    TargetView::NULL
                } else {
                    let res = self
                        .resources
                        .get(resource)
                        .ok_or_else(|| format!("CreateDepthStencilView unknown resource {resource:#x}"))?;
                    let words = decode_target_words(*desc)?;
                    TargetView::dsv(res, words.as_ref())?
                };
                let h = self.desc_heaps.get_mut(&heap_id).unwrap();
                let slot = h.targets.get_mut(idx).ok_or("DSV slot out of range")?;
                *slot = tv;
                Ok(Handled::Done)
            }
            Call::CreateConstantBufferView { buffer_location, size, dest } => {
                let (heap_id, idx) = self
                    .find_cpu_slot(*dest)
                    .ok_or_else(|| format!("CreateConstantBufferView unknown CPU handle {dest:#x}"))?;
                let dst = self.prepare_desc_write(heap_id, idx, heap_kind::CBV_SRV_UAV)?;
                let live_va = self.descriptor_va(*buffer_location)
                    .inspect_err(|_| unsafe { resource_heap::failed_view(dst, false) })?;
                unsafe { resource_heap::write_cbv(dst, Some((live_va, *size))) };
                Ok(Handled::Done)
            }
            Call::CreateSampler { desc, dest } => {
                let (heap_id, idx) = self
                    .find_cpu_slot(*dest)
                    .ok_or_else(|| format!("CreateSampler unknown CPU handle {dest:#x}"))?;
                let dst = self.prepare_desc_write(heap_id, idx, heap_kind::SAMPLER)?;
                let sd = read_copy::<SamplerDesc>(desc)
                    .inspect_err(|_| unsafe { sampler_heap::failed_write(dst) })?;
                unsafe { sampler_heap::write(dst, &sd)? };
                Ok(Handled::Done)
            }
            Call::CopyDescriptorsSimple { count, dest, src, heap_type } => {
                self.copy_descriptors(*dest, *src, u64::from(*count), *heap_type)?;
                Ok(Handled::Done)
            }
            Call::CopyDescriptors { dest_ranges, src_ranges, heap_type } => {
                let stride = descriptor::descriptor_size(*heap_type)
                    .ok_or_else(|| format!("invalid heap_type {heap_type}"))? as u64;
                // Zip the ranges just as the CPU writer does. Never expand
                // an unchecked trace count into an array of individual slots.
                let ranges = |raw: &d3d12_metal::trace::U64s| {
                    if !raw.len().is_multiple_of(2) {
                        return Err("CopyDescriptors range list must have even length");
                    }
                    let mut total = 0u64;
                    let mut spans = SmallCopy::<(u64, u64), 8>::new(raw.len() / 2, (0, 0));
                    for i in (0..raw.len()).step_by(2) {
                        let (start, count) = (raw.get(i), raw.get(i + 1));
                        if count == 0 {
                            continue;
                        }
                        total = total.checked_add(count).ok_or("descriptor count overflow")?;
                        start.checked_add(count.checked_mul(stride).ok_or("descriptor range overflow")?)
                            .ok_or("descriptor handle overflow")?;
                        spans.push((start, count));
                    }
                    Ok((total, spans))
                };
                let (nd, dst) = ranges(dest_ranges)?;
                let (ns, src) = ranges(src_ranges)?;
                if nd != ns {
                    return Err("CopyDescriptors source and destination counts differ".into());
                }
                let mut dests = dst.as_slice().iter().copied();
                let (mut d, mut left) = (0, 0);
                for &(mut s, mut remaining) in src.as_slice() {
                    while remaining != 0 {
                        if left == 0 {
                            (d, left) = dests.next().ok_or("missing descriptor destination")?;
                        }
                        let n = remaining.min(left);
                        self.copy_descriptors(d, s, n, *heap_type)?;
                        d += n * stride;
                        s += n * stride;
                        left -= n;
                        remaining -= n;
                    }
                }
                Ok(Handled::Done)
            }
            Call::WriteResource { resource, offset, data, .. } => {
                // Captured traces do not record CPU fence waits (`SetEventOnCompletion`), while
                // `Queue::execute_command_lists` submits asynchronously. Drain unblocked queues
                // before overwriting shared upload memory so an earlier submission never reads
                // data written for a later submission, without deadlocking queues waiting on a
                // producer that appears later in the trace.
                self.drain_unblocked_queues();
                let res = self
                    .resources
                    .get(resource)
                    .ok_or_else(|| format!("WriteResource unknown resource {resource:#x}"))?;
                let ptr = res
                    .cpu_ptr()
                    .ok_or_else(|| format!("WriteResource on non-CPU-accessible resource {resource:#x}"))?;
                let end = offset
                    .checked_add(data.len() as u64)
                    .ok_or("WriteResource offset overflow")?;
                if end > res.desc.Width {
                    return Err(format!("WriteResource {offset}+{} exceeds resource width {}", data.len(), res.desc.Width));
                }
                unsafe {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.add(*offset as usize), data.len());
                }
                res.record_cpu_copy(*offset, data);
                Ok(Handled::Done)
            }
            Call::Reset { list, allocator, pso } => {
                let alloc = self
                    .allocators
                    .get(allocator)
                    .ok_or_else(|| format!("Reset unknown allocator {allocator:#x}"))?;
                let live_pso = if *pso != 0 { self.psos.get(pso).cloned() } else { None };
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("Reset unknown command list {list:#x}"))?;
                l.cl.begin(alloc)?;
                l.alloc_id = *allocator;
                l.initial_pso = *pso;
                l.timing.begin(&mut l.cl, self.gpu_timer.as_mut())?;
                l.pending_indirect_relocs.clear();
                let old_retained = std::mem::take(&mut l.retained_resources);
                let old_desc_heaps = std::mem::take(&mut l.retained_desc_heaps);
                let old_query_heaps = std::mem::take(&mut l.retained_query_heaps);
                if let Some(p) = live_pso {
                    bind_pso(&mut l.cl, p);
                }
                if !old_retained.is_empty() {
                    self.retired.push(Box::new(old_retained));
                }
                if !old_desc_heaps.is_empty() {
                    self.retired.push(Box::new(old_desc_heaps));
                }
                if !old_query_heaps.is_empty() {
                    self.retired.push(Box::new(old_query_heaps));
                }
                Ok(Handled::Done)
            }
            Call::Close { list } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("Close unknown command list {list:#x}"))?;
                if let ListTiming::Started(start) = l.timing {
                    l.timing = ListTiming::Expired;
                    let timer = self.gpu_timer.as_mut().ok_or("missing benchmark GPU timer")?;
                    let end = timer.alloc_slot()?;
                    l.cl.close_with_timestamp(&timer.heap, end)?;
                    l.timing = ListTiming::Closed(start, end);
                } else {
                    l.cl.close()?;
                }
                Ok(Handled::Done)
            }
            Call::ClearState { list, pso } => {
                let live_pso = if *pso != 0 { self.psos.get(pso).cloned() } else { None };
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("ClearState unknown command list {list:#x}"))?;
                l.cl.clear_state();
                if let Some(p) = live_pso {
                    bind_pso(&mut l.cl, p);
                }
                Ok(Handled::Done)
            }
            Call::SetPredication { list, buffer, aligned_offset, operation } => {
                let pred_res = if *buffer == 0 {
                    None
                } else {
                    let res = self
                        .resources
                        .get(buffer)
                        .cloned()
                        .ok_or_else(|| format!("SetPredication unknown buffer {buffer:#x}"))?;
                    Some(res)
                };
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("SetPredication unknown command list {list:#x}"))?;
                if let Some(r) = pred_res {
                    let binding = IndirectBuffer::new(&r, *aligned_offset)
                        .ok_or("SetPredication invalid predicate buffer")?;
                    l.cl.set_predication_buffer(binding, *operation)?;
                    l.retained_resources.push(r);
                } else {
                    l.cl.set_predication(None);
                }
                Ok(Handled::Done)
            }
            Call::ResourceBarrier { list, barriers } => {
                let elem = std::mem::size_of::<ResourceBarrier>();
                if !barriers.len().is_multiple_of(elem) {
                    return Err(format!(
                        "{}[]: {} bytes is not a multiple of {elem}",
                        std::any::type_name::<ResourceBarrier>(),
                        barriers.len()
                    ));
                }
                let count = barriers.len() / elem;
                let mut items = SmallCopy::<Barrier, 8>::new(count, Barrier::Full);
                let mut barrier_res = SmallList::<Arc<Resource>, 8>::new(count);
                let mut aliases = Vec::new();
                for chunk in barriers.chunks_exact(elem) {
                    let b = read_copy::<ResourceBarrier>(chunk)?;
                    match b.Type {
                        0 => {
                            let res_id = b.u[0];
                            let ptr = if let Some(r) = self.resources.get(&res_id) {
                                barrier_res.push(Arc::clone(r));
                                Arc::as_ptr(r) as usize
                            } else {
                                0
                            };
                            let sub = b.u[1] as u32;
                            let before = (b.u[1] >> 32) as u32;
                            let after = b.u[2] as u32;
                            match b.Flags {
                                1 => items.push(Barrier::SplitBegin(ptr, sub, before, after)),
                                2 => items.push(Barrier::SplitEnd(ptr, sub, before, after)),
                                _ => items.push(Barrier::Transition(ptr, before, after)),
                            }
                        }
                        1 if b.Flags == 0 => {
                            let mut endpoint = |id| {
                                if id == 0 {
                                    return Ok(None);
                                }
                                let r = self.resources.get(&id)
                                    .ok_or_else(|| format!("ResourceBarrier unknown alias endpoint {id:#x}"))?;
                                barrier_res.push(Arc::clone(r));
                                Ok::<_, String>(Some(r.as_ref()))
                            };
                            aliases.push(AliasingBarrier::new(endpoint(b.u[0])?, endpoint(b.u[1])?));
                            items.push(Barrier::Full);
                        }
                        2 => {
                            let res_id = b.u[0];
                            let ptr = if let Some(r) = self.resources.get(&res_id) {
                                barrier_res.push(Arc::clone(r));
                                Arc::as_ptr(r) as usize
                            } else {
                                0
                            };
                            items.push(Barrier::Uav(ptr));
                        }
                        _ => return Err(format!("invalid ResourceBarrier type/flags {}/{}", b.Type, b.Flags)),
                    }
                }
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("ResourceBarrier unknown command list {list:#x}"))?;
                barrier_res.drain_into(&mut l.retained_resources);
                l.cl.barrier_list_scoped(items.as_slice(), aliases);
                Ok(Handled::Done)
            }
            Call::SetPipelineState { list, pso } => {
                let live_pso = self
                    .psos
                    .get(pso)
                    .cloned()
                    .ok_or_else(|| format!("SetPipelineState unknown PSO {pso:#x}"))?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("SetPipelineState unknown command list {list:#x}"))?;
                bind_pso(&mut l.cl, live_pso);
                Ok(Handled::Done)
            }
            Call::SetGraphicsRootSignature { list, root_signature }
            | Call::SetComputeRootSignature { list, root_signature } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                let root = if matches!(rec.call, Call::SetComputeRootSignature { .. }) {
                    &mut l.cl.compute_root
                } else {
                    &mut l.cl.gfx_root
                };
                if *root_signature == 0 {
                    // Match the bridge's NULL setter, including cached table
                    // invalidation before the next binding.
                    let next = root.bind_gen.wrapping_add(1);
                    *root = Default::default();
                    root.bind_gen = next;
                } else {
                    let rs = self.root_sigs.get(root_signature)
                        .ok_or_else(|| format!("{} unknown RS {root_signature:#x}", rec.call.name()))?;
                    root.set_root_signature(rs.clone())?;
                }
                Ok(Handled::Done)
            }
            Call::SetDescriptorHeaps { list, heaps } => {
                let (mut res_gpu, mut samp_gpu) = (0u64, 0u64);
                let mut bound_heaps = SmallList::<Arc<DescriptorHeap>, 4>::new(heaps.len());
                for hid in heaps.iter() {
                    let h = self
                        .desc_heaps
                        .get(&hid)
                        .ok_or_else(|| format!("SetDescriptorHeaps unknown heap {hid:#x}"))?;
                    bound_heaps.push(Arc::clone(&h.heap));
                    match h.heap.kind {
                        heap_kind::CBV_SRV_UAV => res_gpu = h.heap.gpu_base,
                        heap_kind::SAMPLER => samp_gpu = h.heap.gpu_base,
                        _ => {}
                    }
                }
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                bound_heaps.drain_into(&mut l.retained_desc_heaps);
                l.cl.set_descriptor_heaps(res_gpu, samp_gpu);
                Ok(Handled::Done)
            }
            Call::SetRootDescriptorTable { list, compute, param, gpu_handle } => {
                let live_gpu = self.translate_gpu_handle(*gpu_handle)?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                if *compute {
                    l.cl.compute_root.set_table(*param, live_gpu)?;
                } else {
                    l.cl.gfx_root.set_table(*param, live_gpu)?;
                }
                Ok(Handled::Done)
            }
            Call::SetRoot32BitConstants { list, compute, param, dest_offset, values } => {
                let mut vals = SmallCopy::<u32, 64>::new(values.len(), 0);
                for v in values.iter() {
                    vals.push(v);
                }
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                if *compute {
                    l.cl.compute_root.set_constants(*param, *dest_offset, vals.as_slice())?;
                } else {
                    l.cl.gfx_root.set_constants(*param, *dest_offset, vals.as_slice())?;
                }
                Ok(Handled::Done)
            }
            Call::SetRootView { list, compute, param, gpu_va, .. } => {
                let live_va = self.descriptor_va(*gpu_va)?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                if *compute {
                    l.cl.compute_root.set_descriptor(*param, live_va)?;
                } else {
                    l.cl.gfx_root.set_descriptor(*param, live_va)?;
                }
                Ok(Handled::Done)
            }
            Call::IASetPrimitiveTopology { list, topology } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.gfx.topology = *topology;
                Ok(Handled::Done)
            }
            Call::IASetVertexBuffers { list, start_slot, views } => {
                let elem = std::mem::size_of::<VertexBufferView>();
                if !views.len().is_multiple_of(elem) {
                    return Err(format!("VertexBufferView[]: {} bytes is not a multiple of {elem}", views.len()));
                }
                let mut translated = SmallCopy::<(usize, (u64, u32, u32)), 16>::new(
                    views.len() / elem,
                    (0, (0, 0, 0)),
                );
                for (i, chunk) in views.chunks_exact(elem).enumerate() {
                    let v = pod::read::<VertexBufferView>(chunk)?;
                    let slot = *start_slot as usize + i;
                    translated.push((slot, (self.translate_gpu_va(v.BufferLocation), v.SizeInBytes, v.StrideInBytes)));
                }
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                for &(slot, entry) in translated.as_slice() {
                    if slot < l.cl.gfx.vbs.len() {
                        l.cl.gfx.vbs[slot] = entry;
                    }
                }
                Ok(Handled::Done)
            }
            Call::IASetIndexBuffer { list, view } => {
                let ib = match view {
                    Some(b) => {
                        let v = pod::read::<IndexBufferView>(b)?;
                        Some((self.translate_gpu_va(v.BufferLocation), v.SizeInBytes, v.Format))
                    }
                    None => None,
                };
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.gfx.ib = ib;
                Ok(Handled::Done)
            }
            Call::RSSetViewports { list, viewports } => {
                let vps = read_copy_small::<Viewport, 8>(viewports, Viewport::default())?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.set_viewports_d3d(vps.as_slice());
                Ok(Handled::Done)
            }
            Call::RSSetScissorRects { list, rects } => {
                let rs = read_copy_array::<Rect>(rects)?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.set_scissors(rs);
                Ok(Handled::Done)
            }
            Call::OMSetRenderTargets { list, rtvs, dsv } => {
                let mut live_rtvs = Vec::with_capacity(rtvs.len());
                let mut bound_res = SmallList::<Arc<Resource>, 9>::new(rtvs.len() + 1);
                let mut first_rtv_res = None;
                for h in rtvs.iter() {
                    if h == 0 {
                        live_rtvs.push(TargetView::NULL);
                    } else {
                        let (tv, res) = self.resolve_target_view(h)?;
                        if let Some(r) = res {
                            if first_rtv_res.is_none() {
                                first_rtv_res = Some(Arc::clone(&r));
                            }
                            bound_res.push(r);
                        }
                        live_rtvs.push(tv);
                    }
                }
                if first_rtv_res.is_some() {
                    self.last_rtv = first_rtv_res;
                }
                let live_dsv = if *dsv != 0 {
                    let (tv, res) = self.resolve_target_view(*dsv)?;
                    if let Some(r) = res {
                        bound_res.push(r);
                    }
                    Some(tv)
                } else {
                    None
                };
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                bound_res.drain_into(&mut l.retained_resources);
                l.cl.set_render_targets(live_rtvs, live_dsv);
                Ok(Handled::Done)
            }
            Call::OMSetBlendFactor { list, factor } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.set_blend_factor(*factor);
                Ok(Handled::Done)
            }
            Call::OMSetStencilRef { list, stencil_ref } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.set_stencil_ref(*stencil_ref);
                Ok(Handled::Done)
            }
            Call::OMSetFrontAndBackStencilRef { list, front, back } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.set_front_and_back_stencil_ref(*front, *back);
                Ok(Handled::Done)
            }
            Call::OMSetDepthBounds { list, min, max } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.set_depth_bounds(*min, *max);
                Ok(Handled::Done)
            }
            Call::ClearRenderTargetView { list, rtv, color, rects } => {
                let (tv, res) = self.resolve_target_view(*rtv)?;
                if let Some(ref r) = res {
                    self.last_rtv = Some(Arc::clone(r));
                }
                let rs = read_copy_small::<Rect, 4>(rects, Rect::default())?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                if let Some(r) = res {
                    l.retained_resources.push(r);
                }
                unsafe { l.cl.clear_rtv(&tv, *color, rs.as_slice())? };
                Ok(Handled::Done)
            }
            Call::ClearDepthStencilView { list, dsv, flags, depth, stencil, rects } => {
                let (tv, res) = self.resolve_target_view(*dsv)?;
                let rs = read_copy_small::<Rect, 4>(rects, Rect::default())?;
                let clear_d = (*flags & 1) != 0;
                let clear_s = (*flags & 2) != 0;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                if let Some(r) = res {
                    l.retained_resources.push(r);
                }
                unsafe { l.cl.clear_dsv(&tv, clear_d, *depth, clear_s, *stencil, rs.as_slice())? };
                Ok(Handled::Done)
            }
            Call::ClearUnorderedAccessViewUint { list, cpu_handle, resource, values, rects, .. } => {
                let res = self
                    .resources
                    .get(resource)
                    .cloned()
                    .ok_or_else(|| format!("ClearUAVUint unknown resource {resource:#x}"))?;
                let live_cpu = self.clear_handle(*cpu_handle)?;
                let mut v = [0u32; 4];
                for (i, x) in values.iter().take(4).enumerate() {
                    v[i] = x;
                }
                let rs = read_copy_small::<Rect, 4>(rects, Rect::default())?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.clear_uav_handle(live_cpu, &res, ClearValue::Uint(v), rs.as_slice())?;
                l.retained_resources.push(res);
                Ok(Handled::Done)
            }
            Call::ClearUnorderedAccessViewFloat { list, cpu_handle, resource, values, rects, .. } => {
                let res = self
                    .resources
                    .get(resource)
                    .cloned()
                    .ok_or_else(|| format!("ClearUAVFloat unknown resource {resource:#x}"))?;
                let live_cpu = self.clear_handle(*cpu_handle)?;
                let rs = read_copy_small::<Rect, 4>(rects, Rect::default())?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.clear_uav_handle(live_cpu, &res, ClearValue::Float(*values), rs.as_slice())?;
                l.retained_resources.push(res);
                Ok(Handled::Done)
            }
            Call::DiscardResource { list, resource, region } => {
                let res = self
                    .resources
                    .get(resource)
                    .cloned()
                    .ok_or_else(|| format!("DiscardResource unknown resource {resource:#x}"))?;
                let reg = region.and_then(|b| {
                    if b.len() >= 24 {
                        let rects = u32::from_le_bytes(b[0..4].try_into().unwrap());
                        let first = u32::from_le_bytes(b[16..20].try_into().unwrap());
                        let count = u32::from_le_bytes(b[20..24].try_into().unwrap());
                        Some((rects, first, count))
                    } else {
                        None
                    }
                });
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.discard_resource(&res, reg);
                l.retained_resources.push(res);
                Ok(Handled::Done)
            }
            Call::DrawInstanced { list, vertex_count, instance_count, start_vertex, start_instance } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.draw(*vertex_count, *instance_count, *start_vertex, *start_instance)?;
                Ok(Handled::Done)
            }
            Call::DrawIndexedInstanced { list, index_count, instance_count, start_index, base_vertex, start_instance } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.draw_indexed(*index_count, *instance_count, *start_index, *base_vertex, *start_instance)?;
                Ok(Handled::Done)
            }
            Call::Dispatch { list, x, y, z } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.dispatch(*x, *y, *z)?;
                Ok(Handled::Done)
            }
            Call::DispatchMesh { list, x, y, z } => {
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.dispatch_mesh(*x, *y, *z)?;
                Ok(Handled::Done)
            }
            Call::ExecuteIndirect { list, signature, max_count, args, args_offset, count, count_offset } => {
                let sig = self
                    .cmd_sigs
                    .get(signature)
                    .cloned()
                    .ok_or_else(|| format!("ExecuteIndirect unknown signature {signature:#x}"))?;
                let args_res = self
                    .resources
                    .get(args)
                    .cloned()
                    .ok_or_else(|| format!("ExecuteIndirect unknown args buffer {args:#x}"))?;
                let (count_binding, count_res) = if *count != 0 {
                    let c_res = self
                        .resources
                        .get(count)
                        .cloned()
                        .ok_or_else(|| format!("ExecuteIndirect unknown count buffer {count:#x}"))?;
                    let binding = IndirectBuffer::new(&c_res, *count_offset)
                        .filter(|b| b.covers(4, 4))
                        .ok_or("ExecuteIndirect invalid count buffer range or alignment")?;
                    (Some(binding), Some(c_res))
                } else {
                    (None, None)
                };
                let args_len = (*max_count as usize)
                    .checked_mul(sig.layout.stride as usize)
                    .ok_or("ExecuteIndirect args byte length overflow")?;
                // Check the original D3D range even when relocation will
                // replace the address and offset with those of a scratch buffer.
                let original = IndirectBuffer::new(&args_res, *args_offset)
                    .filter(|b| b.covers(args_len as u64, 4))
                    .ok_or("ExecuteIndirect invalid argument buffer range or alignment")?;
                let relocated_scratch = if !sig.va_offsets.is_empty() && args_len > 0 {
                    let src_bytes = args_res.shared_slice(*args_offset, args_len).ok_or_else(|| {
                        format!(
                            "ExecuteIndirect signature {signature:#x} has {} embedded GPU VA field(s), \
                             but argument buffer {args:#x} has no CPU-accessible or CPU-shadowed copy to relocate",
                            sig.va_offsets.len()
                        )
                    })?;
                    let scratch = self.build_relocated_indirect_args(&sig, *max_count, src_bytes)?;
                    Some(scratch)
                } else {
                    None
                };
                let (binding, args_cpu) = match relocated_scratch.as_ref() {
                    Some(s) => (
                        IndirectBuffer::new(s, 0)
                            .filter(|b| b.covers(args_len as u64, 4))
                            .ok_or("ExecuteIndirect invalid relocated argument buffer")?,
                        s.shared_slice(0, args_len),
                    ),
                    None => (original, args_res.shared_slice(*args_offset, args_len)),
                };
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.execute_indirect_buffers(&sig.layout, *max_count, binding, args_cpu, count_binding)?;
                l.retained_resources.push(args_res);
                if let Some(cr) = count_res {
                    l.retained_resources.push(cr);
                }
                if let Some(scratch) = relocated_scratch {
                    l.retained_resources.push(Arc::clone(&scratch));
                    l.pending_indirect_relocs.push(PendingIndirectReloc {
                        sig,
                        max_count: *max_count,
                        src_res_id: *args,
                        src_offset: *args_offset,
                        args_len,
                        scratch,
                    });
                }
                Ok(Handled::Done)
            }
            Call::CopyBufferRegion { list, dst, dst_offset, src, src_offset, size } => {
                let dr = self
                    .resources
                    .get(dst)
                    .cloned()
                    .ok_or_else(|| format!("CopyBufferRegion unknown dst {dst:#x}"))?;
                let sr = self
                    .resources
                    .get(src)
                    .cloned()
                    .ok_or_else(|| format!("CopyBufferRegion unknown src {src:#x}"))?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.copy_buffer(&dr, *dst_offset, &sr, *src_offset, *size)?;
                l.retained_resources.push(dr);
                l.retained_resources.push(sr);
                Ok(Handled::Done)
            }
            Call::CopyTextureRegion { list, dst, dst_x, dst_y, dst_z, src, src_box } => {
                let (d_res, d_kind) = Self::decode_copy_loc_owned(&self.resources, dst)?;
                let (s_res, s_kind) = Self::decode_copy_loc_owned(&self.resources, src)?;
                let sbox = match src_box {
                    Some(b) => Some(read_copy::<CopyBox>(b)?),
                    None => None,
                };
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                let dloc = match d_kind {
                    Ok(sub) => CopyLoc::Subresource(d_res.as_ref(), sub),
                    Err(fp) => CopyLoc::Footprint(d_res.as_ref(), fp),
                };
                let sloc = match s_kind {
                    Ok(sub) => CopyLoc::Subresource(s_res.as_ref(), sub),
                    Err(fp) => CopyLoc::Footprint(s_res.as_ref(), fp),
                };
                l.cl.copy_texture_region(dloc, [*dst_x, *dst_y, *dst_z], sloc, sbox)?;
                l.retained_resources.push(d_res);
                l.retained_resources.push(s_res);
                Ok(Handled::Done)
            }
            Call::CopyResource { list, dst, src } => {
                let dr = self
                    .resources
                    .get(dst)
                    .cloned()
                    .ok_or_else(|| format!("CopyResource unknown dst {dst:#x}"))?;
                let sr = self
                    .resources
                    .get(src)
                    .cloned()
                    .ok_or_else(|| format!("CopyResource unknown src {src:#x}"))?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.copy_resource(&dr, &sr)?;
                l.retained_resources.push(dr);
                l.retained_resources.push(sr);
                Ok(Handled::Done)
            }
            Call::ResolveSubresource { list, dst, dst_sub, src, src_sub, format } => {
                let dr = self
                    .resources
                    .get(dst)
                    .cloned()
                    .ok_or_else(|| format!("ResolveSubresource unknown dst {dst:#x}"))?;
                let sr = self
                    .resources
                    .get(src)
                    .cloned()
                    .ok_or_else(|| format!("ResolveSubresource unknown src {src:#x}"))?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                l.cl.resolve_subresource(&dr, *dst_sub, &sr, *src_sub, *format)?;
                l.retained_resources.push(dr);
                l.retained_resources.push(sr);
                Ok(Handled::Done)
            }
            Call::BeginQuery { list, heap, query_type, index } => {
                let qh = self
                    .query_heaps
                    .get(heap)
                    .cloned()
                    .ok_or_else(|| format!("BeginQuery unknown heap {heap:#x}"))?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                match *query_type {
                    query::query_type::OCCLUSION => l.cl.begin_occlusion(&qh, *index, false)?,
                    query::query_type::BINARY_OCCLUSION => l.cl.begin_occlusion(&qh, *index, true)?,
                    _ => return Ok(Handled::Skipped),
                }
                l.retained_query_heaps.push(qh);
                Ok(Handled::Done)
            }
            Call::EndQuery { list, heap, query_type, index } => {
                let qh = self
                    .query_heaps
                    .get(heap)
                    .cloned()
                    .ok_or_else(|| format!("EndQuery unknown heap {heap:#x}"))?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                match *query_type {
                    query::query_type::TIMESTAMP => l.cl.write_timestamp(&qh, *index)?,
                    query::query_type::OCCLUSION | query::query_type::BINARY_OCCLUSION => {
                        l.cl.end_occlusion(&qh, *index)?;
                    }
                    _ => return Ok(Handled::Skipped),
                }
                l.retained_query_heaps.push(qh);
                Ok(Handled::Done)
            }
            Call::ResolveQueryData { list, heap, query_type, start, count, dst, dst_offset } => {
                let qh = self
                    .query_heaps
                    .get(heap)
                    .cloned()
                    .ok_or_else(|| format!("ResolveQueryData unknown heap {heap:#x}"))?;
                let dr = self
                    .resources
                    .get(dst)
                    .cloned()
                    .ok_or_else(|| format!("ResolveQueryData unknown dst {dst:#x}"))?;
                let l = self
                    .lists
                    .get_mut(list)
                    .ok_or_else(|| format!("unknown command list {list:#x}"))?;
                match *query_type {
                    query::query_type::TIMESTAMP => l.cl.resolve_timestamps(&qh, *start, *count, &dr, *dst_offset)?,
                    query::query_type::OCCLUSION | query::query_type::BINARY_OCCLUSION => {
                        l.cl.resolve_occlusion(&qh, *start, *count, &dr, *dst_offset)?;
                    }
                    _ => return Ok(Handled::Skipped),
                }
                l.retained_query_heaps.push(qh);
                l.retained_resources.push(dr);
                Ok(Handled::Done)
            }
            Call::BuildRaytracingAccelerationStructure { .. }
            | Call::EmitRaytracingAccelerationStructurePostbuildInfo { .. }
            | Call::CopyRaytracingAccelerationStructure { .. }
            | Call::SetPipelineState1 { .. }
            | Call::DispatchRays { .. } => Ok(Handled::Skipped),
            Call::Marker { .. } | Call::FrameEnd { .. } => Ok(Handled::Done),
            Call::ExecuteCommandLists { queue, lists } => {
                let q = self
                    .queues
                    .get(queue)
                    .cloned()
                    .ok_or_else(|| format!("ExecuteCommandLists unknown queue {queue:#x}"))?;
                // Validate list existence, uniqueness within this batch, and repeated-submission
                // timing soundness before removing any list from `self.lists`.
                let mut batch_seen: HashSet<u64> = HashSet::with_capacity(lists.len());
                for id in lists.iter() {
                    if !batch_seen.insert(id) {
                        return Err(format!("ExecuteCommandLists duplicate list {id:#x} in single batch"));
                    }
                    let l = self
                        .lists
                        .get(&id)
                        .ok_or_else(|| format!("ExecuteCommandLists unknown list {id:#x}"))?;
                    let timed = self.gpu_timer.as_ref().is_some_and(|t| t.armed)
                        && l.cl.kind != ListType::Bundle;
                    match l.timing {
                        ListTiming::Untimed if !timed => {}
                        ListTiming::Closed(..) => {}
                        ListTiming::Submitted => return Err(format!(
                            "cannot benchmark repeated submission of closed command list {id:#x} \
                             without Reset (would overwrite its timestamps)"
                        )),
                        _ => return Err(format!(
                            "cannot submit command list {id:#x} without a closed timestamp pair in this batch"
                        )),
                    }
                }
                // Extract command lists in submission order, execute as one batch, then restore.
                let mut taken: Vec<(u64, LiveCommandList)> = Vec::with_capacity(lists.len());
                for id in lists.iter() {
                    let l = self.lists.remove(&id).unwrap();
                    taken.push((id, l));
                }
                // Refresh any relocated indirect argument scratch buffers from their source
                // upload buffers right before submission so captured `WriteResource` updates
                // emitted via `tr::sync_uploads()` after `ExecuteIndirect` are reflected.
                for (_, l) in &taken {
                    for reloc in &l.pending_indirect_relocs {
                        if let Some(src_res) = self.resources.get(&reloc.src_res_id) {
                            if let Some(src_bytes) = src_res.shared_slice(reloc.src_offset, reloc.args_len) {
                                self.write_relocated_indirect_args(
                                    &reloc.scratch,
                                    &reloc.sig,
                                    reloc.max_count,
                                    src_bytes,
                                )?;
                            }
                        }
                    }
                }
                {
                    let mut refs: Vec<&mut CommandList> = taken.iter_mut().map(|(_, l)| &mut l.cl).collect();
                    if let Err(e) = q.try_execute_command_lists(&mut refs) {
                        self.lists.extend(taken);
                        return Err(format!("ExecuteCommandLists rejected batch: {e}"));
                    }
                }
                self.queue_busy.insert(*queue);
                for (id, mut l) in taken {
                    if let ListTiming::Closed(start, end) = l.timing {
                        if let Some(t) = self.gpu_timer.as_mut().filter(|t| t.armed) {
                            t.pairs.push((start, end));
                        }
                        l.timing = ListTiming::Submitted;
                    }
                    self.lists.insert(id, l);
                }
                Ok(Handled::Done)
            }
            Call::QueueSignal { queue, fence, value } => {
                let q = self
                    .queues
                    .get(queue)
                    .ok_or_else(|| format!("QueueSignal unknown queue {queue:#x}"))?;
                let f = self
                    .fences
                    .get(fence)
                    .ok_or_else(|| format!("QueueSignal unknown fence {fence:#x}"))?;
                q.signal(f, *value);
                self.fence_signals.entry(*fence).or_default().push((*value, Some(*queue)));
                Ok(Handled::Done)
            }
            Call::QueueWait { queue, fence, value } => {
                let q = self
                    .queues
                    .get(queue)
                    .ok_or_else(|| format!("QueueWait unknown queue {queue:#x}"))?;
                let f = self
                    .fences
                    .get(fence)
                    .ok_or_else(|| format!("QueueWait unknown fence {fence:#x}"))?;
                q.wait(f, *value);
                self.queue_waits.entry(*queue).or_default().push((*fence, *value));
                Ok(Handled::Done)
            }
            Call::FenceSignal { fence, value } => {
                let f = self
                    .fences
                    .get(fence)
                    .ok_or_else(|| format!("FenceSignal unknown fence {fence:#x}"))?;
                f.signal_cpu(*value);
                self.fence_signals.entry(*fence).or_default().push((*value, None));
                Ok(Handled::Done)
            }
            Call::CreateSwapChain { queue, swapchain, desc } => {
                if self.swapchains.contains_key(swapchain) {
                    return Err(format!("CreateSwapChain: duplicate still-live swapchain id {swapchain:#x}"));
                }
                let q = self
                    .queues
                    .get(queue)
                    .cloned()
                    .ok_or_else(|| format!("CreateSwapChain unknown queue {queue:#x}"))?;
                let (w, h, fmt, count) = if desc.len() >= 32 {
                    let w = u32::from_le_bytes(desc[0..4].try_into().unwrap());
                    let h = u32::from_le_bytes(desc[4..8].try_into().unwrap());
                    let fmt = u32::from_le_bytes(desc[8..12].try_into().unwrap());
                    let count = u32::from_le_bytes(desc[28..32].try_into().unwrap());
                    (w.max(1), h.max(1), if fmt != 0 { fmt } else { 28 }, count.max(2))
                } else {
                    (256, 256, 28, 2)
                };
                let sc = unsafe {
                    Swapchain::new(std::ptr::null_mut(), q, w, h, fmt, count, &|f| f())?
                };
                self.swapchains.insert(*swapchain, sc);
                self.swapchain_queues.insert(*swapchain, *queue);
                Ok(Handled::Done)
            }
            Call::GetSwapChainBuffer { swapchain, index, resource } => {
                let sc = self
                    .swapchains
                    .get(swapchain)
                    .ok_or_else(|| format!("GetSwapChainBuffer unknown swapchain {swapchain:#x}"))?;
                let buf = sc
                    .buffers
                    .get(*index as usize)
                    .cloned()
                    .ok_or_else(|| format!("swapchain buffer index {index} out of range ({})", sc.buffers.len()))?;
                if let Some(existing) = self.resources.get(resource) {
                    if !Arc::ptr_eq(existing, &buf) {
                        return Err(format!(
                            "GetSwapChainBuffer: duplicate still-live resource id {resource:#x}"
                        ));
                    }
                } else {
                    self.resources.insert(*resource, buf);
                }
                Ok(Handled::Done)
            }
            Call::ResizeBuffers { swapchain, count, width, height, format, .. } => {
                let sc = self
                    .swapchains
                    .get_mut(swapchain)
                    .ok_or_else(|| format!("ResizeBuffers unknown swapchain {swapchain:#x}"))?;
                let new_count = if *count != 0 { *count } else { sc.buffers.len() as u32 };
                let new_w = if *width != 0 { *width } else { sc.width };
                let new_h = if *height != 0 { *height } else { sc.height };
                let new_fmt = if *format != 0 { *format } else { sc.format };
                sc.resize(new_w, new_h, new_fmt, new_count, &|f| f())?;
                Ok(Handled::Done)
            }
            Call::Present { swapchain, sync_interval, .. } => {
                let sc = self
                    .swapchains
                    .get_mut(swapchain)
                    .ok_or_else(|| format!("Present unknown swapchain {swapchain:#x}"))?;
                if let Some(bb) = sc.buffers.get(sc.current).cloned() {
                    self.last_presented = Some(bb);
                }
                let si = if self.disable_vsync { 0 } else { *sync_interval };
                sc.present(si)?;
                if let Some(&qid) = self.swapchain_queues.get(swapchain) {
                    self.queue_busy.insert(qid);
                }
                Ok(Handled::Done)
            }
        }
    }

    fn finish(&mut self) -> Result<(), String> {
        let blocked = self.blocked_queues();
        if !blocked.is_empty() {
            self.drain_unblocked_queues();
            return Err(format!(
                "cannot finish GPU replay: queue(s) {blocked:?} remain blocked on unsignaled fence waits"
            ));
        }
        self.checked_idle()
    }
}

impl Drop for MetalBackend {
    fn drop(&mut self) {
        // Release any blocked cross-queue waits via CPU signal before draining so dropping
        // a rejected backend after an early error never hangs waiting on an unsignaled fence.
        if !self.blocked_queues().is_empty() {
            for waits in self.queue_waits.values() {
                for &(fid, val) in waits {
                    if let Some(f) = self.fences.get(&fid) {
                        if f.completed() < val {
                            f.signal_cpu(val);
                        }
                    }
                    for (rfid, f) in &self.retired_fences {
                        if *rfid == fid && f.completed() < val {
                            f.signal_cpu(val);
                        }
                    }
                }
            }
        }
        self.wait_all_idle();
    }
}

fn bind_pso(cl: &mut CommandList, pso: LivePso) {
    match pso {
        LivePso::Graphics(p) => cl.set_graphics_pipeline(p),
        LivePso::Mesh(p) => cl.set_mesh_pipeline(p),
        LivePso::Compute(p) => cl.set_compute_pipeline(p),
    }
}

/// Compute the byte offset within each indirect command stride of every 64-bit GPU virtual
/// address field (`VERTEX_BUFFER_VIEW`, `INDEX_BUFFER_VIEW`, `CONSTANT_BUFFER_VIEW`,
/// `SHADER_RESOURCE_VIEW`, `UNORDERED_ACCESS_VIEW`).
pub(crate) fn indirect_va_offsets(args: &[ArgumentDesc]) -> Vec<u32> {
    let mut off = 0u32;
    let mut out = Vec::new();
    for &(ty, u) in args {
        match ty {
            indirect_arg::DRAW => off = off.saturating_add(16),
            indirect_arg::DRAW_INDEXED => off = off.saturating_add(20),
            indirect_arg::DISPATCH | indirect_arg::DISPATCH_MESH => off = off.saturating_add(12),
            indirect_arg::CONSTANT => off = off.saturating_add(4u32.saturating_mul(u[2])),
            indirect_arg::CONSTANT_BUFFER_VIEW
            | indirect_arg::SHADER_RESOURCE_VIEW
            | indirect_arg::UNORDERED_ACCESS_VIEW => {
                out.push(off);
                off = off.saturating_add(8);
            }
            indirect_arg::INCREMENTING_CONSTANT => {}
            indirect_arg::VERTEX_BUFFER_VIEW | indirect_arg::INDEX_BUFFER_VIEW => {
                out.push(off);
                off = off.saturating_add(16);
            }
            _ => {}
        }
    }
    out
}

fn decode_target_words(desc: Option<&[u8]>) -> Result<Option<[u32; 6]>, String> {
    let Some(b) = desc else { return Ok(None) };
    if b.is_empty() {
        return Ok(None);
    }
    let mut words = [0u32; 6];
    for i in 0..6 {
        if (i + 1) * 4 <= b.len() {
            words[i] = u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        }
    }
    Ok(Some(words))
}

fn decode_fixed_state(d: &TraceGfxPso) -> Result<(BlendDesc, state::RasterState, state::DepthStencilState), String> {
    let blend = pod::read::<BlendDesc>(d.blend)?;
    let raster = match d.raster_version {
        0 => state::raster_state(&pod::read::<RasterizerDesc>(d.rasterizer)?),
        1 => state::raster_state1(&pod::read::<RasterizerDesc1>(d.rasterizer)?),
        2 => state::raster_state2(&pod::read::<RasterizerDesc2>(d.rasterizer)?),
        v => return Err(format!("unknown rasterizer desc version {v}")),
    };
    let depth_stencil = match d.depth_stencil_version {
        0 => state::depth_stencil_state(&pod::read::<DepthStencilDesc>(d.depth_stencil)?),
        1 => state::depth_stencil_state1(&pod::read::<DepthStencilDesc1>(d.depth_stencil)?),
        2 => state::depth_stencil_state2(&pod::read::<DepthStencilDesc2>(d.depth_stencil)?),
        v => return Err(format!("unknown depth-stencil desc version {v}")),
    };
    Ok((blend, raster, depth_stencil))
}

fn decode_graphics_desc<'a>(d: &'a TraceGfxPso<'a>) -> Result<GraphicsDesc<'a>, String> {
    let (blend, raster, depth_stencil) = decode_fixed_state(d)?;
    let input_layout = if d.input_layout.is_empty() {
        Vec::new()
    } else {
        d3d12_metal::trace::decode_input_layout(d.input_layout)
            .map_err(|e| e.0)?
            .into_iter()
            .map(|e| InputElement {
                semantic_name: e.semantic_name,
                semantic_index: e.semantic_index,
                format: e.format,
                input_slot: e.input_slot,
                aligned_byte_offset: e.aligned_byte_offset,
                input_slot_class: e.input_slot_class,
                instance_data_step_rate: e.instance_data_step_rate,
            })
            .collect()
    };
    Ok(GraphicsDesc {
        vs: d.vs,
        ps: (!d.ps.is_empty()).then_some(d.ps),
        blend,
        sample_mask: d.sample_mask,
        raster,
        depth_stencil,
        input_layout,
        strip_cut: d.ib_strip_cut_value,
        topology_type: d.primitive_topology_type,
        rtv_formats: d.rtv_formats.to_vec(),
        dsv_format: d.dsv_format,
        sample_count: d.sample_count.max(1),
    })
}

fn decode_mesh_desc<'a>(amp: &'a [u8], mesh: &'a [u8], d: &'a TraceGfxPso<'a>) -> Result<MeshDesc<'a>, String> {
    let (blend, raster, depth_stencil) = decode_fixed_state(d)?;
    Ok(MeshDesc {
        amplification: (!amp.is_empty()).then_some(amp),
        mesh,
        pixel: (!d.ps.is_empty()).then_some(d.ps),
        blend,
        sample_mask: d.sample_mask,
        raster,
        depth_stencil,
        rtv_formats: d.rtv_formats.to_vec(),
        dsv_format: d.dsv_format,
        sample_count: d.sample_count.max(1),
    })
}

fn read_copy<T: Copy>(b: &[u8]) -> Result<T, String> {
    let want = std::mem::size_of::<T>();
    if b.len() != want {
        return Err(format!("{}: {} bytes, expected {want}", std::any::type_name::<T>(), b.len()));
    }
    Ok(unsafe { std::ptr::read_unaligned(b.as_ptr().cast::<T>()) })
}

fn read_copy_prefix<T: Copy>(b: &[u8]) -> Result<T, String> {
    let want = std::mem::size_of::<T>();
    let head = b
        .get(..want)
        .ok_or_else(|| format!("{}: {} bytes, expected at least {want}", std::any::type_name::<T>(), b.len()))?;
    read_copy(head)
}

enum SmallCopy<T: Copy, const N: usize> {
    Stack { buf: [T; N], len: usize },
    Heap(Vec<T>),
}

impl<T: Copy, const N: usize> SmallCopy<T, N> {
    fn new(cap: usize, init: T) -> Self {
        if cap <= N {
            Self::Stack { buf: [init; N], len: 0 }
        } else {
            Self::Heap(Vec::with_capacity(cap))
        }
    }

    fn push(&mut self, v: T) {
        match self {
            Self::Stack { buf, len } if *len < N => {
                buf[*len] = v;
                *len += 1;
            }
            Self::Stack { buf, len } => {
                let mut vec = Vec::with_capacity((*len * 2).max(1));
                vec.extend_from_slice(&buf[..*len]);
                vec.push(v);
                *self = Self::Heap(vec);
            }
            Self::Heap(vec) => vec.push(v),
        }
    }

    fn as_slice(&self) -> &[T] {
        match self {
            Self::Stack { buf, len } => &buf[..*len],
            Self::Heap(vec) => vec.as_slice(),
        }
    }
}

enum SmallList<T, const N: usize> {
    Stack { buf: [Option<T>; N], len: usize },
    Heap(Vec<T>),
}

impl<T, const N: usize> SmallList<T, N> {
    fn new(cap: usize) -> Self {
        if cap <= N {
            Self::Stack { buf: std::array::from_fn(|_| None), len: 0 }
        } else {
            Self::Heap(Vec::with_capacity(cap))
        }
    }

    fn push(&mut self, v: T) {
        match self {
            Self::Stack { buf, len } if *len < N => {
                buf[*len] = Some(v);
                *len += 1;
            }
            Self::Stack { buf, len } => {
                let mut vec = Vec::with_capacity(*len * 2 + 1);
                for slot in &mut buf[..*len] {
                    vec.push(slot.take().unwrap());
                }
                vec.push(v);
                *self = Self::Heap(vec);
            }
            Self::Heap(vec) => vec.push(v),
        }
    }

    fn drain_into(self, dst: &mut Vec<T>) {
        match self {
            Self::Stack { buf, len } => {
                dst.reserve(len);
                for slot in buf.into_iter().take(len) {
                    dst.push(slot.unwrap());
                }
            }
            Self::Heap(vec) => dst.extend(vec),
        }
    }
}

fn read_copy_small<T: Copy, const N: usize>(b: &[u8], init: T) -> Result<SmallCopy<T, N>, String> {
    let n = std::mem::size_of::<T>();
    if !b.len().is_multiple_of(n) {
        return Err(format!("{}[]: {} bytes is not a multiple of {n}", std::any::type_name::<T>(), b.len()));
    }
    let mut out = SmallCopy::new(b.len() / n, init);
    for chunk in b.chunks_exact(n) {
        out.push(read_copy(chunk)?);
    }
    Ok(out)
}

fn read_copy_array<T: Copy>(b: &[u8]) -> Result<Vec<T>, String> {
    let n = std::mem::size_of::<T>();
    if !b.len().is_multiple_of(n) {
        return Err(format!("{}[]: {} bytes is not a multiple of {n}", std::any::type_name::<T>(), b.len()));
    }
    b.chunks_exact(n).map(read_copy).collect()
}
