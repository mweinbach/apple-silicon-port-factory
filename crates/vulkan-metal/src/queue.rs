//! Vulkan queue backed by `MTL4CommandQueue`, sharing `metal-core`'s residency
//! set, `SharedEvent` (`MTLSharedEvent`), and iOS backgrounding `lifecycle` gate.

use crate::command::{replay_into_metal, Cmd, Mtl3Bridge, SubmissionKeepAlive};
use crate::memory::{VkDeviceMemoryObj, SPARSE_PAGE_BYTES};
use crate::resource::{VkBufferObj, VkImageObj};
use crate::swapchain::{copy_swapchain_to_drawable, VkSwapchainObj};
use crate::sync::{VkFenceObj, VkSemaphoreObj};
use crate::vk::*;
use metal_core::sync::SharedEvent as MtlFence;
use metal_core::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSRange;
use objc2_metal::*;
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

struct InFlight {
    seq: u64,
    allocator: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
    _cb: Retained<ProtocolObject<dyn MTL4CommandBuffer>>,
    _keep: SubmissionKeepAlive,
}

unsafe impl Send for InFlight {}
unsafe impl Sync for InFlight {}

pub struct SubmitBatch {
    pub waits: Vec<(Arc<VkSemaphoreObj>, u64)>,
    pub commands: Vec<Vec<Cmd>>,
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
    mtl: Retained<ProtocolObject<dyn MTL4CommandQueue>>,
    mtl3: OnceLock<Retained<ProtocolObject<dyn MTLCommandQueue>>>,
    timeline: Arc<MtlFence>,
    next_seq: AtomicU64,
    submit_lock: Mutex<()>,
    in_flight: Mutex<VecDeque<InFlight>>,
    free_allocators: Mutex<Vec<Retained<ProtocolObject<dyn MTL4CommandAllocator>>>>,
    /// Retains backing `VkDeviceMemoryObj` / heaps mapped into sparse resources.
    sparse_heaps: Mutex<Vec<Arc<VkDeviceMemoryObj>>>,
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
            mtl,
            mtl3: OnceLock::new(),
            timeline,
            next_seq: AtomicU64::new(0),
            submit_lock: Mutex::new(()),
            in_flight: Mutex::new(VecDeque::new()),
            free_allocators: Mutex::new(Vec::new()),
            sparse_heaps: Mutex::new(Vec::new()),
        })
    }

    fn reclaim(&self) {
        let done = self.timeline.completed();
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
            let mut pool = self.free_allocators.lock().unwrap();
            for item in released {
                if pool.len() < 16 {
                    item.allocator.reset();
                    pool.push(item.allocator);
                }
            }
        }
    }

    fn ensure_mtl3(&self) -> Result<&ProtocolObject<dyn MTLCommandQueue>, String> {
        if let Some(q) = self.mtl3.get() {
            return Ok(q);
        }
        let q = self
            .dev
            .dev
            .newCommandQueue()
            .ok_or_else(|| "failed to create Metal 3 command queue for tessellation".to_string())?;
        self.dev.with_committed_residency(|| {
            q.addResidencySet(&self.dev.residency);
        });
        let _ = self.mtl3.set(q);
        Ok(self.mtl3.get().unwrap())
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
                        .dev
                        .dev
                        .newCommandBuffer()
                        .ok_or(VK_ERROR_OUT_OF_HOST_MEMORY)?;
                    cb.beginCommandBufferWithAllocator(&allocator);
                    let mut keep = SubmissionKeepAlive::default();
                    struct Bridge<'q> {
                        q: &'q VkQueueObj,
                        allocator: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
                    }
                    impl Mtl3Bridge for Bridge<'_> {
                        fn flush_and_run_mtl3(
                            &mut self,
                            cb: &mut Retained<ProtocolObject<dyn MTL4CommandBuffer>>,
                            scratch_residency: Option<Retained<ProtocolObject<dyn MTLResidencySet>>>,
                            keep: &mut SubmissionKeepAlive,
                            run: &mut dyn FnMut(
                                &ProtocolObject<dyn MTLCommandBuffer>,
                            ) -> Result<(), String>,
                        ) -> Result<(), String> {
                            if let Some(ref r) = scratch_residency {
                                cb.useResidencySet(r);
                            }
                            cb.endCommandBuffer();
                            let seq1 = self.q.next_seq.fetch_add(1, Ordering::AcqRel) + 1;
                            self.q.dev.with_committed_residency(|| {
                                let opts = MTL4CommitOptions::new();
                                #[cfg(target_os = "ios")]
                                let _submission = metal_core::lifecycle::enter();
                                #[cfg(target_os = "ios")]
                                metal_core::lifecycle::track(&opts);
                                let mut ptr = NonNull::from(&**cb);
                                unsafe {
                                    self.q.mtl.commit_count_options(
                                        NonNull::from(&mut ptr),
                                        1,
                                        &opts,
                                    );
                                }
                            });
                            for qp in &keep.query_pools {
                                qp.note_submit(&self.q.timeline, seq1);
                            }
                            self.q.timeline.signal_gpu(&self.q.mtl, seq1);

                            let mtl3_res: Result<u64, String> = (|| {
                                let mtl3_q = self.q.ensure_mtl3()?;
                                let mcb = mtl3_q.commandBuffer().ok_or(
                                    "failed to create Metal 3 command buffer for tessellation",
                                )?;
                                if let Some(ref r) = scratch_residency {
                                    mcb.useResidencySet(r);
                                }
                                mcb.encodeWaitForEvent_value(
                                    ProtocolObject::from_ref(&*self.q.timeline.ev),
                                    seq1,
                                );
                                run(&mcb)?;
                                let seq2 = self.q.next_seq.fetch_add(1, Ordering::AcqRel) + 1;
                                self.q.timeline.note_gpu_signal_emitted(seq2);
                                mcb.encodeSignalEvent_value(
                                    ProtocolObject::from_ref(&*self.q.timeline.ev),
                                    seq2,
                                );
                                self.q.dev.with_committed_residency(|| {
                                    mcb.commit();
                                });
                                self.q.timeline.wait_gpu(&self.q.mtl, seq2);
                                Ok(seq2)
                            })();
                            let park_seq = mtl3_res.as_ref().copied().unwrap_or(seq1);
                            let new_alloc = self.q.acquire_allocator()?;
                            let new_cb = self
                                .q
                                .dev
                                .dev
                                .newCommandBuffer()
                                .ok_or("failed to create Metal 4 command buffer")?;
                            new_cb.beginCommandBufferWithAllocator(&new_alloc);
                            let old_alloc = std::mem::replace(&mut self.allocator, new_alloc);
                            let old_cb = std::mem::replace(cb, new_cb);
                            let mut old_keep = std::mem::take(keep);
                            old_keep.residency = scratch_residency;
                            self.q.in_flight.lock().unwrap().push_back(InFlight {
                                seq: park_seq,
                                allocator: old_alloc,
                                _cb: old_cb,
                                _keep: old_keep,
                            });
                            mtl3_res.map(|_| ())
                        }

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
                                let opts = MTL4CommitOptions::new();
                                #[cfg(target_os = "ios")]
                                let _submission = metal_core::lifecycle::enter();
                                #[cfg(target_os = "ios")]
                                metal_core::lifecycle::track(&opts);
                                let mut ptr = NonNull::from(&**cb);
                                unsafe {
                                    self.q.mtl.commit_count_options(
                                        NonNull::from(&mut ptr),
                                        1,
                                        &opts,
                                    );
                                }
                            });
                            for qp in &keep.query_pools {
                                qp.note_submit(&self.q.timeline, seq);
                            }
                            self.q.timeline.signal_gpu(&self.q.mtl, seq);
                            let _ = self.q.timeline.wait_cpu(seq, u64::MAX);
                            let new_alloc = self.q.acquire_allocator()?;
                            let new_cb = self
                                .q
                                .dev
                                .dev
                                .newCommandBuffer()
                                .ok_or("failed to create Metal 4 command buffer")?;
                            new_cb.beginCommandBufferWithAllocator(&new_alloc);
                            let old_alloc = std::mem::replace(&mut self.allocator, new_alloc);
                            let old_cb = std::mem::replace(cb, new_cb);
                            let mut old_keep = std::mem::take(keep);
                            old_keep.residency = scratch_residency;
                            self.q.in_flight.lock().unwrap().push_back(InFlight {
                                seq,
                                allocator: old_alloc,
                                _cb: old_cb,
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
                        let opts = MTL4CommitOptions::new();
                        #[cfg(target_os = "ios")]
                        let _submission = metal_core::lifecycle::enter();
                        #[cfg(target_os = "ios")]
                        metal_core::lifecycle::track(&opts);
                        let mut ptr = NonNull::from(&*cb);
                        unsafe {
                            self.mtl.commit_count_options(NonNull::from(&mut ptr), 1, &opts);
                        }
                    });
                    for qp in &keep.query_pools {
                        qp.note_submit(&self.timeline, seq);
                    }
                    self.timeline.signal_gpu(&self.mtl, seq);
                    self.in_flight.lock().unwrap().push_back(InFlight {
                        seq,
                        allocator,
                        _cb: cb,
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
        let mut retained_mems = Vec::new();
        for batch in batches {
            for (sem, val) in &batch.waits {
                sem.enqueue_wait(&self.mtl, *val);
            }
            for sb in batch.buffers {
                if !sb.buffer.is_sparse {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                }
                let Some(bound) = sb.buffer.binding() else {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                };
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
                            retained_mems.push(m);
                            (
                                MTLSparseTextureMappingMode::Map,
                                Some(h),
                                (m_off / SPARSE_PAGE_BYTES) as usize,
                            )
                        }
                        None => (MTLSparseTextureMappingMode::Unmap, None, 0),
                    };
                    let mut op = MTL4UpdateSparseBufferMappingOperation {
                        mode,
                        bufferRange: NSRange {
                            location: start_tile,
                            length: num_tiles,
                        },
                        heapOffset: heap_tile,
                    };
                    self.dev.with_committed_residency(|| unsafe {
                        self.mtl.updateBufferMappings_heap_operations_count(
                            &bound.mtl,
                            heap.as_deref(),
                            NonNull::from(&mut op),
                            1,
                        );
                    });
                }
            }
            for si in batch.image_opaque {
                if !si.image.is_sparse() {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                }
                let Some(tex) = si.image.mtl() else {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                };
                let first_tail = tex.firstMipmapInTail();
                let tail_bytes = tex.tailSizeInBytes() as u64;
                let tail_tiles = tail_bytes.div_ceil(SPARSE_PAGE_BYTES).max(1) as usize;
                for (res_off, size, mem, flags) in si.binds {
                    if size == 0 {
                        continue;
                    }
                    let (mode, heap, heap_tile) = match mem {
                        Some((m, m_off)) => {
                            if m_off % SPARSE_PAGE_BYTES != 0 {
                                return Err(VK_ERROR_INITIALIZATION_FAILED);
                            }
                            let h = m.ensure_placement_heap()?.clone();
                            retained_mems.push(m);
                            (
                                MTLSparseTextureMappingMode::Map,
                                Some(h),
                                (m_off / SPARSE_PAGE_BYTES) as usize,
                            )
                        }
                        None => (MTLSparseTextureMappingMode::Unmap, None, 0),
                    };
                    if flags & VK_SPARSE_MEMORY_BIND_METADATA_BIT != 0 || first_tail < tex.mipmapLevelCount() {
                        let start_tile = (res_off / SPARSE_PAGE_BYTES) as usize;
                        let count = (size.div_ceil(SPARSE_PAGE_BYTES) as usize).min(tail_tiles);
                        let mut op = MTL4UpdateSparseTextureMappingOperation {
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
                            textureLevel: first_tail.min(tex.mipmapLevelCount().saturating_sub(1)),
                            textureSlice: 0,
                            heapOffset: heap_tile,
                        };
                        self.dev.with_committed_residency(|| unsafe {
                            self.mtl.updateTextureMappings_heap_operations_count(
                                tex,
                                heap.as_deref(),
                                NonNull::from(&mut op),
                                1,
                            );
                        });
                    }
                }
            }
            for si in batch.images {
                if !si.image.is_sparse() {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                }
                let Some(tex) = si.image.mtl() else {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                };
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
                for b in si.binds {
                    let ox = b.offset.x.max(0) as u32;
                    let oy = b.offset.y.max(0) as u32;
                    let oz = b.offset.z.max(0) as u32;
                    if ox % tw != 0 || oy % th != 0 || oz % td != 0 {
                        return Err(VK_ERROR_INITIALIZATION_FAILED);
                    }
                    let sx = b.extent.width.div_ceil(tw) as usize;
                    let sy = b.extent.height.div_ceil(th) as usize;
                    let sz = b.extent.depth.div_ceil(td) as usize;
                    if sx == 0 || sy == 0 || sz == 0 {
                        continue;
                    }
                    let (mode, heap, heap_tile) = match b.memory {
                        Some((m, m_off)) => {
                            if m_off % SPARSE_PAGE_BYTES != 0 {
                                return Err(VK_ERROR_INITIALIZATION_FAILED);
                            }
                            let h = m.ensure_placement_heap()?.clone();
                            retained_mems.push(m);
                            (
                                MTLSparseTextureMappingMode::Map,
                                Some(h),
                                (m_off / SPARSE_PAGE_BYTES) as usize,
                            )
                        }
                        None => (MTLSparseTextureMappingMode::Unmap, None, 0),
                    };
                    let mut op = MTL4UpdateSparseTextureMappingOperation {
                        mode,
                        textureRegion: MTLRegion {
                            origin: MTLOrigin {
                                x: (ox / tw) as usize,
                                y: (oy / th) as usize,
                                z: (oz / td) as usize,
                            },
                            size: MTLSize {
                                width: sx,
                                height: sy,
                                depth: sz,
                            },
                        },
                        textureLevel: b.mip_level as usize,
                        textureSlice: b.array_layer as usize,
                        heapOffset: heap_tile,
                    };
                    self.dev.with_committed_residency(|| unsafe {
                        self.mtl.updateTextureMappings_heap_operations_count(
                            tex,
                            heap.as_deref(),
                            NonNull::from(&mut op),
                            1,
                        );
                    });
                }
            }
            for (sem, val) in &batch.signals {
                sem.enqueue_signal(&self.mtl, *val);
            }
        }
        if !retained_mems.is_empty() {
            let mut g = self.sparse_heaps.lock().unwrap();
            for m in retained_mems {
                if !g.iter().any(|e| Arc::ptr_eq(e, &m)) {
                    g.push(m);
                }
            }
        }
        let seq = self.next_seq.fetch_add(1, Ordering::AcqRel) + 1;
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
        let _guard = self.submit_lock.lock().unwrap();
        objc2::rc::autoreleasepool(|_| {
            for sem in waits {
                sem.enqueue_wait(&self.mtl, 0);
            }
            let mut results = Vec::with_capacity(swapchains.len());
            for (sc, idx) in swapchains {
                let Some(img) = sc.images.get(*idx as usize) else {
                    results.push(VK_ERROR_OUT_OF_DATE_KHR);
                    continue;
                };
                let Some(src_tex) = img.mtl() else {
                    results.push(VK_ERROR_DEVICE_LOST);
                    continue;
                };
                let Some(drawable) = sc.surface.next_drawable() else {
                    // Unattached/headless CAMetalLayer may yield no drawable; the swapchain
                    // image itself is already rendered and readable on GPU/CPU.
                    #[cfg(target_os = "ios")]
                    metal_core::lifecycle::presented();
                    results.push(VK_SUCCESS);
                    continue;
                };
                let Ok(allocator) = self.acquire_allocator() else {
                    results.push(VK_ERROR_OUT_OF_HOST_MEMORY);
                    continue;
                };
                let Some(cb) = self.dev.dev.newCommandBuffer() else {
                    results.push(VK_ERROR_OUT_OF_HOST_MEMORY);
                    continue;
                };
                cb.beginCommandBufferWithAllocator(&allocator);
                let exact = copy_swapchain_to_drawable(&cb, src_tex, &drawable);
                cb.endCommandBuffer();

                let md: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
                let seq = self.next_seq.fetch_add(1, Ordering::AcqRel) + 1;
                self.dev.with_committed_residency(|| {
                    let opts = MTL4CommitOptions::new();
                    #[cfg(target_os = "ios")]
                    let _submission = metal_core::lifecycle::enter();
                    #[cfg(target_os = "ios")]
                    metal_core::lifecycle::track(&opts);
                    self.mtl.waitForDrawable(md);
                    let mut ptr = NonNull::from(&*cb);
                    unsafe {
                        self.mtl.commit_count_options(NonNull::from(&mut ptr), 1, &opts);
                    }
                    self.mtl.signalDrawable(md);
                    md.present();
                    #[cfg(target_os = "ios")]
                    metal_core::lifecycle::presented();
                });
                self.timeline.signal_gpu(&self.mtl, seq);
                sc.note_presented(*idx as usize, seq);
                let mut keep = SubmissionKeepAlive::default();
                keep.images.push(Arc::clone(img));
                self.in_flight.lock().unwrap().push_back(InFlight {
                    seq,
                    allocator,
                    _cb: cb,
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

    pub fn wait_seq(&self, seq: u64) {
        if seq > 0 {
            let _ = self.timeline.wait_cpu(seq, u64::MAX);
        }
    }
}
