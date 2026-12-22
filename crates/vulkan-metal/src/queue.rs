//! Vulkan queue backed by `MTL4CommandQueue`, sharing `metal-core`'s residency
//! set, `SharedEvent` (`MTLSharedEvent`), and iOS backgrounding `lifecycle` gate.

use crate::command::{
    replay_into_metal, Cmd, QueueFlushBridge, StageTables, SubmissionKeepAlive,
};
use crate::device::VkDeviceObj;
use crate::memory::{VkDeviceMemoryObj, SPARSE_PAGE_BYTES};
use crate::resource::{VkBufferObj, VkImageObj};
use crate::swapchain::{copy_swapchain_to_drawable, VkSwapchainObj};
use crate::sync::{VkFenceObj, VkSemaphoreObj};
use crate::vk::*;
use metal_core::sync::SharedEvent as MtlFence;
use metal_core::upload::PooledUploadRing;
use metal_core::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::Message;
use objc2_foundation::NSRange;
use objc2_metal::*;
use objc2_quartz_core::CAMetalDrawable;
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

struct InFlight {
    seq: u64,
    allocator: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
    cb: Retained<ProtocolObject<dyn MTL4CommandBuffer>>,
    _keep: SubmissionKeepAlive,
}

unsafe impl Send for InFlight {}
unsafe impl Sync for InFlight {}

pub struct SubmitBatch {
    pub waits: Vec<(Arc<VkSemaphoreObj>, u64)>,
    pub commands: Vec<Arc<[Cmd]>>,
    pub signals: Vec<(Arc<VkSemaphoreObj>, u64)>,
}

pub struct SparseBufferBind {
    pub buffer: Arc<VkBufferObj>,
    pub binds: Vec<(u64, u64, Option<(Arc<VkDeviceMemoryObj>, u64)>)>,
}

pub struct SparseImageTileBind {
    pub mip_level: u32,
    pub array_layer: u32,
    pub offset: VkOffset3D,
    pub extent: VkExtent3D,
    pub memory: Option<(Arc<VkDeviceMemoryObj>, u64)>,
}

pub struct SparseImageBind {
    pub image: Arc<VkImageObj>,
    pub binds: Vec<SparseImageTileBind>,
}

pub struct SparseImageOpaqueBind {
    pub image: Arc<VkImageObj>,
    pub binds: Vec<(u64, u64, Option<(Arc<VkDeviceMemoryObj>, u64)>, u32)>,
}

pub struct SparseBindBatch {
    pub waits: Vec<(Arc<VkSemaphoreObj>, u64)>,
    pub buffers: Vec<SparseBufferBind>,
    pub image_opaque: Vec<SparseImageOpaqueBind>,
    pub images: Vec<SparseImageBind>,
    pub signals: Vec<(Arc<VkSemaphoreObj>, u64)>,
}

pub struct VkQueueObj {
    dev: &'static Device,
    owner: OnceLock<Weak<VkDeviceObj>>,
    mtl: Retained<ProtocolObject<dyn MTL4CommandQueue>>,
    timeline: Arc<MtlFence>,
    next_seq: AtomicU64,
    submit_lock: Mutex<()>,
    in_flight: Mutex<VecDeque<InFlight>>,
    free_allocators: Mutex<Vec<Retained<ProtocolObject<dyn MTL4CommandAllocator>>>>,
    free_cbs: Mutex<Vec<Retained<ProtocolObject<dyn MTL4CommandBuffer>>>>,
    stage_tables: OnceLock<StageTables>,
    /// Sparse backing memory released by an unmap/overwrite, kept alive until the
    /// queue timeline passes the `bind_sparse` submission that unmapped it.
    deferred_sparse_mem: Mutex<VecDeque<(u64, Vec<Arc<VkDeviceMemoryObj>>)>>,
}

unsafe impl Send for VkQueueObj {}
unsafe impl Sync for VkQueueObj {}

impl VkQueueObj {
    pub fn new(dev: &'static Device) -> Option<Self> {
        let mtl = dev.dev.newMTL4CommandQueue()?;
        dev.attach_residency(&mtl);
        let timeline = Arc::new(MtlFence::new(0)?);
        Some(Self {
            dev,
            owner: OnceLock::new(),
            mtl,
            timeline,
            next_seq: AtomicU64::new(0),
            submit_lock: Mutex::new(()),
            in_flight: Mutex::new(VecDeque::new()),
            free_allocators: Mutex::new(Vec::new()),
            free_cbs: Mutex::new(Vec::new()),
            stage_tables: OnceLock::new(),
            deferred_sparse_mem: Mutex::new(VecDeque::new()),
        })
    }

    pub fn set_owner(&self, dev: &Arc<VkDeviceObj>) {
        let _ = self.owner.set(Arc::downgrade(dev));
    }

    #[inline]
    pub fn owner(&self) -> Option<Arc<VkDeviceObj>> {
        self.owner.get()?.upgrade()
    }

    fn commit_one(&self, cb: &ProtocolObject<dyn MTL4CommandBuffer>) {
        let mut ptr = NonNull::from(cb);
        #[cfg(target_os = "ios")]
        {
            let opts = MTL4CommitOptions::new();
            let _submission = metal_core::lifecycle::enter();
            metal_core::lifecycle::track(&opts);
            unsafe {
                self.mtl
                    .commit_count_options(NonNull::from(&mut ptr), 1, &opts);
            }
        }
        #[cfg(not(target_os = "ios"))]
        unsafe {
            self.mtl.commit_count(NonNull::from(&mut ptr), 1);
        }
    }

    fn stage_tables(&self) -> Result<&StageTables, String> {
        if let Some(t) = self.stage_tables.get() {
            return Ok(t);
        }
        let created = StageTables::new(self.dev)?;
        let _ = self.stage_tables.set(created);
        Ok(self.stage_tables.get().unwrap())
    }

    fn reclaim(&self) {
        let done = self.timeline.completed();
        {
            let mut dm = self.deferred_sparse_mem.lock().unwrap();
            while dm.front().is_some_and(|(seq, _)| *seq <= done) {
                dm.pop_front();
            }
        }
        let mut released = Vec::new();
        {
            let mut q = self.in_flight.lock().unwrap();
            while q.front().is_some_and(|item| item.seq <= done) {
                if let Some(item) = q.pop_front() {
                    released.push(item);
                }
            }
        }
        if !released.is_empty() {
            let mut apool = self.free_allocators.lock().unwrap();
            let mut cpool = self.free_cbs.lock().unwrap();
            let reuse_cb = !self.dev.shader_validation;
            for item in released {
                if apool.len() < 16 {
                    item.allocator.reset();
                    apool.push(item.allocator);
                }
                if reuse_cb && cpool.len() < 16 {
                    cpool.push(item.cb);
                }
            }
        }
    }

    fn acquire_allocator(&self) -> Result<Retained<ProtocolObject<dyn MTL4CommandAllocator>>, String> {
        if let Some(a) = self.free_allocators.lock().unwrap().pop() {
            return Ok(a);
        }
        self.dev
            .dev
            .newCommandAllocator()
            .ok_or_else(|| "failed to create Metal 4 command allocator".to_string())
    }

    fn acquire_cb(&self) -> Result<Retained<ProtocolObject<dyn MTL4CommandBuffer>>, String> {
        if !self.dev.shader_validation {
            if let Some(cb) = self.free_cbs.lock().unwrap().pop() {
                return Ok(cb);
            }
        }
        self.dev
            .dev
            .newCommandBuffer()
            .ok_or_else(|| "failed to create Metal 4 command buffer".to_string())
    }

    pub fn submit(
        &self,
        batches: Vec<SubmitBatch>,
        fence: Option<Arc<VkFenceObj>>,
    ) -> Result<(), VkResult> {
        self.reclaim();
        let _guard = self.submit_lock.lock().unwrap();
        objc2::rc::autoreleasepool(|_| {
            for batch in batches {
                for (sem, val) in &batch.waits {
                    sem.enqueue_wait(&self.mtl, *val);
                }
                if !batch.commands.is_empty() {
                    let allocator = self
                        .acquire_allocator()
                        .map_err(|_| VK_ERROR_OUT_OF_HOST_MEMORY)?;
                    let mut cb = self
                        .acquire_cb()
                        .map_err(|_| VK_ERROR_OUT_OF_HOST_MEMORY)?;
                    let tables = self
                        .stage_tables()
                        .map_err(|_| VK_ERROR_OUT_OF_HOST_MEMORY)?;
                    cb.beginCommandBufferWithAllocator(&allocator);
                    let mut keep = SubmissionKeepAlive::default();
                    struct Bridge<'q> {
                        q: &'q VkQueueObj,
                        allocator: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
                    }
                    impl QueueFlushBridge for Bridge<'_> {
                        fn flush_and_wait(
                            &mut self,
                            cb: &mut Retained<ProtocolObject<dyn MTL4CommandBuffer>>,
                            scratch_residency: Option<Retained<ProtocolObject<dyn MTLResidencySet>>>,
                            keep: &mut SubmissionKeepAlive,
                        ) -> Result<(), String> {
                            if let Some(ref r) = scratch_residency {
                                cb.useResidencySet(r);
                            }
                            cb.endCommandBuffer();
                            let seq = self.q.next_seq.fetch_add(1, Ordering::AcqRel) + 1;
                            self.q.dev.with_committed_residency(|| {
                                self.q.commit_one(&**cb);
                            });
                            for qp in &keep.query_pools {
                                qp.note_submit(&self.q.timeline, seq);
                            }
                            self.q.timeline.signal_gpu(&self.q.mtl, seq);
                            let _ = self.q.timeline.wait_cpu(seq, u64::MAX);
                            let new_alloc = self.q.acquire_allocator()?;
                            let new_cb = self.q.acquire_cb()?;
                            new_cb.beginCommandBufferWithAllocator(&new_alloc);
                            let old_alloc = std::mem::replace(&mut self.allocator, new_alloc);
                            let old_cb = std::mem::replace(cb, new_cb);
                            let mut old_keep = std::mem::take(keep);
                            old_keep.residency = scratch_residency;
                            self.q.in_flight.lock().unwrap().push_back(InFlight {
                                seq,
                                allocator: old_alloc,
                                cb: old_cb,
                                _keep: old_keep,
                            });
                            Ok(())
                        }
                    }
                    let mut bridge = Bridge { q: self, allocator };
                    if let Err(e) = replay_into_metal(
                        self.dev,
                        &mut cb,
                        &batch.commands,
                        tables,
                        &mut keep,
                        &mut bridge,
                    ) {
                        log::error!(target: "vulkan", "command buffer replay failed: {e}");
                        cb.endCommandBuffer();
                        return Err(VK_ERROR_DEVICE_LOST);
                    }
                    let allocator = bridge.allocator;
                    cb.endCommandBuffer();
                    let seq = self.next_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    self.dev.with_committed_residency(|| {
                        self.commit_one(&cb);
                    });
                    for qp in &keep.query_pools {
                        qp.note_submit(&self.timeline, seq);
                    }
                    self.timeline.signal_gpu(&self.mtl, seq);
                    self.in_flight.lock().unwrap().push_back(InFlight {
                        seq,
                        allocator,
                        cb,
                        _keep: keep,
                    });
                }
                for (sem, val) in &batch.signals {
                    sem.enqueue_signal(&self.mtl, *val);
                }
            }
            if let Some(f) = fence {
                f.enqueue_signal(&self.mtl);
            }
            Ok(())
        })
    }

    pub fn bind_sparse(
        &self,
        batches: Vec<SparseBindBatch>,
        fence: Option<Arc<VkFenceObj>>,
    ) -> Result<(), VkResult> {
        self.reclaim();
        let _guard = self.submit_lock.lock().unwrap();
        let mut retired_mems: Vec<Arc<VkDeviceMemoryObj>> = Vec::new();
        // Flush contiguous mapping ops targeting the same `(resource, heap)` in one driver call.
        let flush_buf_ops = |mtl: &ProtocolObject<dyn MTLBuffer>,
                             heap: &mut Option<Retained<ProtocolObject<dyn MTLHeap>>>,
                             ops: &mut Vec<MTL4UpdateSparseBufferMappingOperation>| {
            if ops.is_empty() {
                return;
            }
            if let Some(ptr) = NonNull::new(ops.as_mut_ptr()) {
                unsafe {
                    self.mtl.updateBufferMappings_heap_operations_count(
                        mtl,
                        heap.as_deref(),
                        ptr,
                        ops.len(),
                    );
                }
            }
            ops.clear();
            *heap = None;
        };
        let flush_tex_ops = |tex: &ProtocolObject<dyn MTLTexture>,
                             heap: &mut Option<Retained<ProtocolObject<dyn MTLHeap>>>,
                             ops: &mut Vec<MTL4UpdateSparseTextureMappingOperation>| {
            if ops.is_empty() {
                return;
            }
            if let Some(ptr) = NonNull::new(ops.as_mut_ptr()) {
                unsafe {
                    self.mtl.updateTextureMappings_heap_operations_count(
                        tex,
                        heap.as_deref(),
                        ptr,
                        ops.len(),
                    );
                }
            }
            ops.clear();
            *heap = None;
        };
        let same_heap = |a: &Option<Retained<ProtocolObject<dyn MTLHeap>>>,
                         b: &Option<Retained<ProtocolObject<dyn MTLHeap>>>| match (a, b) {
            (None, None) => true,
            (Some(x), Some(y)) => Retained::as_ptr(x) == Retained::as_ptr(y),
            _ => false,
        };
        for batch in batches {
            for (sem, val) in &batch.waits {
                sem.enqueue_wait(&self.mtl, *val);
            }
            let mut has_mapping = false;
            for sb in &batch.buffers {
                if !sb.buffer.is_sparse || sb.buffer.binding().is_none() {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                }
                if !sb.binds.is_empty() {
                    has_mapping = true;
                }
            }
            for si in &batch.image_opaque {
                if !si.image.is_sparse() || si.image.mtl().is_none() {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                }
                if !si.binds.is_empty() {
                    has_mapping = true;
                }
            }
            for si in &batch.images {
                if !si.image.is_sparse() || si.image.mtl().is_none() {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                }
                if !si.binds.is_empty() {
                    has_mapping = true;
                }
            }
            // Prepare heaps first (so any newly created heap stages residency before the single lock).
            let mut buf_runs = Vec::new();
            for sb in batch.buffers {
                let bound = sb.buffer.binding().unwrap();
                let mut ops = Vec::with_capacity(sb.binds.len());
                let mut sb_map = sb.buffer.sparse_bindings.lock().unwrap();
                for (res_off, size, mem) in sb.binds {
                    if size == 0 {
                        continue;
                    }
                    if res_off % SPARSE_PAGE_BYTES != 0 {
                        return Err(VK_ERROR_INITIALIZATION_FAILED);
                    }
                    let start_tile = (res_off / SPARSE_PAGE_BYTES) as usize;
                    let num_tiles = size.div_ceil(SPARSE_PAGE_BYTES) as usize;
                    let (mode, heap, heap_tile) = match mem {
                        Some((m, m_off)) => {
                            if m_off % SPARSE_PAGE_BYTES != 0 {
                                return Err(VK_ERROR_INITIALIZATION_FAILED);
                            }
                            let h = m.ensure_placement_heap()?.clone();
                            sb_map.update_range(start_tile, num_tiles, Some(m), &mut retired_mems);
                            (
                                MTLSparseTextureMappingMode::Map,
                                Some(h),
                                (m_off / SPARSE_PAGE_BYTES) as usize,
                            )
                        }
                        None => {
                            sb_map.update_range(start_tile, num_tiles, None, &mut retired_mems);
                            (MTLSparseTextureMappingMode::Unmap, None, 0)
                        }
                    };
                    ops.push((
                        heap,
                        MTL4UpdateSparseBufferMappingOperation {
                            mode,
                            bufferRange: NSRange {
                                location: start_tile,
                                length: num_tiles,
                            },
                            heapOffset: heap_tile,
                        },
                    ));
                }
                if !ops.is_empty() {
                    buf_runs.push((bound.mtl.clone(), ops));
                }
            }
            let mut tex_runs = Vec::new();
            for si in batch.image_opaque {
                let tex = si.image.mtl().unwrap().retain();
                let first_tail = tex.firstMipmapInTail();
                let tail_bytes = tex.tailSizeInBytes() as u64;
                let tail_tiles = tail_bytes.div_ceil(SPARSE_PAGE_BYTES).max(1) as usize;
                let mut ops = Vec::with_capacity(si.binds.len());
                let mut si_map = si.image.sparse_bindings.lock().unwrap();
                for (res_off, size, mem, flags) in si.binds {
                    if size == 0 {
                        continue;
                    }
                    let start_tile = (res_off / SPARSE_PAGE_BYTES) as usize;
                    let count = (size.div_ceil(SPARSE_PAGE_BYTES) as usize).min(tail_tiles);
                    let (mode, heap, heap_tile) = match mem {
                        Some((m, m_off)) => {
                            if m_off % SPARSE_PAGE_BYTES != 0 {
                                return Err(VK_ERROR_INITIALIZATION_FAILED);
                            }
                            let h = m.ensure_placement_heap()?.clone();
                            si_map.update_range(start_tile, count, Some(m), &mut retired_mems);
                            (
                                MTLSparseTextureMappingMode::Map,
                                Some(h),
                                (m_off / SPARSE_PAGE_BYTES) as usize,
                            )
                        }
                        None => {
                            si_map.update_range(start_tile, count, None, &mut retired_mems);
                            (MTLSparseTextureMappingMode::Unmap, None, 0)
                        }
                    };
                    if flags & VK_SPARSE_MEMORY_BIND_METADATA_BIT != 0
                        || first_tail < tex.mipmapLevelCount()
                    {
                        ops.push((
                            heap,
                            MTL4UpdateSparseTextureMappingOperation {
                                mode,
                                textureRegion: MTLRegion {
                                    origin: MTLOrigin {
                                        x: start_tile,
                                        y: 0,
                                        z: 0,
                                    },
                                    size: MTLSize {
                                        width: count,
                                        height: 1,
                                        depth: 1,
                                    },
                                },
                                textureLevel: first_tail
                                    .min(tex.mipmapLevelCount().saturating_sub(1)),
                                textureSlice: 0,
                                heapOffset: heap_tile,
                            },
                        ));
                    }
                }
                if !ops.is_empty() {
                    tex_runs.push((tex, ops));
                }
            }
            for si in batch.images {
                let tex = si.image.mtl().unwrap().retain();
                let tile = unsafe {
                    self.dev
                        .dev
                        .sparseTileSizeWithTextureType_pixelFormat_sampleCount_sparsePageSize(
                            tex.textureType(),
                            si.image.mtl_format,
                            si.image.samples.max(1) as usize,
                            crate::memory::SPARSE_PAGE_SIZE,
                        )
                };
                let tw = tile.width.max(1) as u32;
                let th = tile.height.max(1) as u32;
                let td = tile.depth.max(1) as u32;
                let mut ops = Vec::with_capacity(si.binds.len());
                let mut si_map = si.image.sparse_bindings.lock().unwrap();
                for b in si.binds {
                    let ox = b.offset.x.max(0) as u32;
                    let oy = b.offset.y.max(0) as u32;
                    let oz = b.offset.z.max(0) as u32;
                    if ox % tw != 0 || oy % th != 0 || oz % td != 0 {
                        return Err(VK_ERROR_INITIALIZATION_FAILED);
                    }
                    let sx = b.extent.width.div_ceil(tw);
                    let sy = b.extent.height.div_ceil(th);
                    let sz = b.extent.depth.div_ceil(td);
                    if sx == 0 || sy == 0 || sz == 0 {
                        continue;
                    }
                    let (mode, heap, heap_tile) = match b.memory {
                        Some((m, m_off)) => {
                            if m_off % SPARSE_PAGE_BYTES != 0 {
                                return Err(VK_ERROR_INITIALIZATION_FAILED);
                            }
                            let h = m.ensure_placement_heap()?.clone();
                            si_map.update_tiles(
                                b.mip_level,
                                b.array_layer,
                                ox / tw,
                                oy / th,
                                oz / td,
                                sx,
                                sy,
                                sz,
                                Some(m),
                                &mut retired_mems,
                            );
                            (
                                MTLSparseTextureMappingMode::Map,
                                Some(h),
                                (m_off / SPARSE_PAGE_BYTES) as usize,
                            )
                        }
                        None => {
                            si_map.update_tiles(
                                b.mip_level,
                                b.array_layer,
                                ox / tw,
                                oy / th,
                                oz / td,
                                sx,
                                sy,
                                sz,
                                None,
                                &mut retired_mems,
                            );
                            (MTLSparseTextureMappingMode::Unmap, None, 0)
                        }
                    };
                    ops.push((
                        heap,
                        MTL4UpdateSparseTextureMappingOperation {
                            mode,
                            textureRegion: MTLRegion {
                                origin: MTLOrigin {
                                    x: (ox / tw) as usize,
                                    y: (oy / th) as usize,
                                    z: (oz / td) as usize,
                                },
                                size: MTLSize {
                                    width: sx as usize,
                                    height: sy as usize,
                                    depth: sz as usize,
                                },
                            },
                            textureLevel: b.mip_level as usize,
                            textureSlice: b.array_layer as usize,
                            heapOffset: heap_tile,
                        },
                    ));
                }
                if !ops.is_empty() {
                    tex_runs.push((tex, ops));
                }
            }
            if has_mapping && (!buf_runs.is_empty() || !tex_runs.is_empty()) {
                self.dev.with_committed_residency(|| {
                    let mut cur_buf_ops = Vec::new();
                    let mut cur_heap = None;
                    for (mtl, ops) in buf_runs {
                        for (h, op) in ops {
                            if !cur_buf_ops.is_empty() && !same_heap(&cur_heap, &h) {
                                flush_buf_ops(&mtl, &mut cur_heap, &mut cur_buf_ops);
                            }
                            if cur_buf_ops.is_empty() {
                                cur_heap = h;
                            }
                            cur_buf_ops.push(op);
                        }
                        flush_buf_ops(&mtl, &mut cur_heap, &mut cur_buf_ops);
                    }
                    let mut cur_tex_ops = Vec::new();
                    let mut cur_heap = None;
                    for (tex, ops) in tex_runs {
                        for (h, op) in ops {
                            if !cur_tex_ops.is_empty() && !same_heap(&cur_heap, &h) {
                                flush_tex_ops(&tex, &mut cur_heap, &mut cur_tex_ops);
                            }
                            if cur_tex_ops.is_empty() {
                                cur_heap = h;
                            }
                            cur_tex_ops.push(op);
                        }
                        flush_tex_ops(&tex, &mut cur_heap, &mut cur_tex_ops);
                    }
                });
            }
            for (sem, val) in &batch.signals {
                sem.enqueue_signal(&self.mtl, *val);
            }
        }
        let seq = self.next_seq.fetch_add(1, Ordering::AcqRel) + 1;
        if !retired_mems.is_empty() {
            self.deferred_sparse_mem
                .lock()
                .unwrap()
                .push_back((seq, retired_mems));
        }
        self.timeline.signal_gpu(&self.mtl, seq);
        if let Some(f) = fence {
            f.enqueue_signal(&self.mtl);
        }
        Ok(())
    }

    pub fn present(
        &self,
        waits: &[Arc<VkSemaphoreObj>],
        swapchains: &[(Arc<VkSwapchainObj>, u32)],
    ) -> Vec<VkResult> {
        self.reclaim();
        // Acquire drawables outside `submit_lock` so waiting on the compositor does
        // not block concurrent `vkQueueSubmit` encoding on this queue.
        objc2::rc::autoreleasepool(|_| {
            let acquired: Vec<_> = swapchains
                .iter()
                .map(|(sc, idx)| {
                    let Some(img) = sc.images.get(*idx as usize) else {
                        return Err(VK_ERROR_OUT_OF_DATE_KHR);
                    };
                    if img.mtl().is_none() {
                        return Err(VK_ERROR_DEVICE_LOST);
                    }
                    Ok(sc.surface.next_drawable())
                })
                .collect();
            let _guard = self.submit_lock.lock().unwrap();
            for sem in waits {
                sem.enqueue_wait(&self.mtl, 0);
            }
            let mut results = Vec::with_capacity(swapchains.len());
            for ((sc, idx), acq) in swapchains.iter().zip(acquired) {
                let drawable = match acq {
                    Ok(Some(d)) => d,
                    Ok(None) => {
                        // Unattached/headless CAMetalLayer may yield no drawable; the swapchain
                        // image itself is already rendered and readable on GPU/CPU.
                        #[cfg(target_os = "ios")]
                        metal_core::lifecycle::presented();
                        results.push(VK_SUCCESS);
                        continue;
                    }
                    Err(e) => {
                        results.push(e);
                        continue;
                    }
                };
                let Some(img) = sc.images.get(*idx as usize) else {
                    results.push(VK_ERROR_OUT_OF_DATE_KHR);
                    continue;
                };
                let Some(src_tex) = img.mtl() else {
                    results.push(VK_ERROR_DEVICE_LOST);
                    continue;
                };
                let Ok(allocator) = self.acquire_allocator() else {
                    results.push(VK_ERROR_OUT_OF_HOST_MEMORY);
                    continue;
                };
                let Ok(cb) = self.acquire_cb() else {
                    results.push(VK_ERROR_OUT_OF_HOST_MEMORY);
                    continue;
                };
                let Ok(tables) = self.stage_tables() else {
                    results.push(VK_ERROR_OUT_OF_HOST_MEMORY);
                    continue;
                };
                let dst = drawable.texture();
                let sw = src_tex.width().max(1);
                let sh = src_tex.height().max(1);
                let cw = sw.min(dst.width().max(1));
                let ch = sh.min(dst.height().max(1));
                let params = crate::blit::BlitParams {
                    uv_rect: [0.0, 0.0, cw as f32 / sw as f32, ch as f32 / sh as f32],
                    slice_or_z: 0.0,
                    mip: 0.0,
                    layer: 0,
                    _pad: 0,
                };
                let mut ring = PooledUploadRing::new(self.dev);
                let Ok(params_addr) = ring.alloc_addr(self.dev, params.as_bytes(), 16) else {
                    results.push(VK_ERROR_OUT_OF_HOST_MEMORY);
                    continue;
                };
                cb.beginCommandBufferWithAllocator(&allocator);
                let exact = copy_swapchain_to_drawable(
                    self.dev,
                    &cb,
                    tables.util(),
                    params_addr,
                    src_tex,
                    &drawable,
                );
                cb.endCommandBuffer();

                let md: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
                let seq = self.next_seq.fetch_add(1, Ordering::AcqRel) + 1;
                self.dev.with_committed_residency(|| {
                    self.mtl.waitForDrawable(md);
                    self.commit_one(&cb);
                    self.mtl.signalDrawable(md);
                    md.present();
                    #[cfg(target_os = "ios")]
                    metal_core::lifecycle::presented();
                });
                self.timeline.signal_gpu(&self.mtl, seq);
                sc.note_presented(*idx as usize, Arc::clone(&self.timeline), seq);
                let mut keep = SubmissionKeepAlive::default();
                keep.upload_ring = ring;
                keep.images.push(Arc::clone(img));
                self.in_flight.lock().unwrap().push_back(InFlight {
                    seq,
                    allocator,
                    cb,
                    _keep: keep,
                });
                results.push(if exact { VK_SUCCESS } else { VK_SUBOPTIMAL_KHR });
            }
            results
        })
    }

    pub fn wait_idle(&self) {
        let seq = self.next_seq.load(Ordering::Acquire);
        if seq > 0 {
            let _ = self.timeline.wait_cpu(seq, u64::MAX);
        }
        self.reclaim();
    }
}
