//! Vulkan queue backed by `MTL4CommandQueue`, sharing `d3d12-metal`'s residency
//! set, `Fence` (`MTLSharedEvent`), and iOS backgrounding `lifecycle` gate.

use crate::command::{replay_into_metal, Cmd, SubmissionKeepAlive};
use crate::swapchain::{copy_swapchain_to_drawable, VkSwapchainObj};
use crate::sync::{VkFenceObj, VkSemaphoreObj};
use crate::vk::*;
use d3d12_metal::metal::fence::Fence as MtlFence;
use d3d12_metal::metal::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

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

pub struct VkQueueObj {
    dev: &'static Device,
    mtl: Retained<ProtocolObject<dyn MTL4CommandQueue>>,
    timeline: MtlFence,
    next_seq: AtomicU64,
    submit_lock: Mutex<()>,
    in_flight: Mutex<VecDeque<InFlight>>,
    free_allocators: Mutex<Vec<Retained<ProtocolObject<dyn MTL4CommandAllocator>>>>,
}

unsafe impl Send for VkQueueObj {}
unsafe impl Sync for VkQueueObj {}

impl VkQueueObj {
    pub fn new(dev: &'static Device) -> Option<Self> {
        let mtl = dev.dev.newMTL4CommandQueue()?;
        dev.attach_residency(&mtl);
        let timeline = MtlFence::new(0)?;
        Some(Self {
            dev,
            mtl,
            timeline,
            next_seq: AtomicU64::new(0),
            submit_lock: Mutex::new(()),
            in_flight: Mutex::new(VecDeque::new()),
            free_allocators: Mutex::new(Vec::new()),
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
                    let cb = self
                        .dev
                        .dev
                        .newCommandBuffer()
                        .ok_or(VK_ERROR_OUT_OF_HOST_MEMORY)?;
                    cb.beginCommandBufferWithAllocator(&allocator);
                    let mut keep = SubmissionKeepAlive::default();
                    if let Err(e) = replay_into_metal(self.dev, &cb, &batch.commands, &mut keep) {
                        log::error!(target: "vulkan", "command buffer replay failed: {e}");
                        cb.endCommandBuffer();
                        return Err(VK_ERROR_DEVICE_LOST);
                    }
                    cb.endCommandBuffer();
                    let seq = self.next_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    self.dev.with_committed_residency(|| {
                        let opts = MTL4CommitOptions::new();
                        #[cfg(target_os = "ios")]
                        let _submission = d3d12_metal::lifecycle::enter();
                        #[cfg(target_os = "ios")]
                        d3d12_metal::lifecycle::track(&opts);
                        let mut ptr = NonNull::from(&*cb);
                        unsafe {
                            self.mtl.commit_count_options(NonNull::from(&mut ptr), 1, &opts);
                        }
                    });
                    let ev: &ProtocolObject<dyn MTLEvent> =
                        ProtocolObject::from_ref(&*self.timeline.ev);
                    self.mtl.signalEvent_value(ev, seq);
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
                    d3d12_metal::lifecycle::presented();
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
                    let _submission = d3d12_metal::lifecycle::enter();
                    #[cfg(target_os = "ios")]
                    d3d12_metal::lifecycle::track(&opts);
                    self.mtl.waitForDrawable(md);
                    let mut ptr = NonNull::from(&*cb);
                    unsafe {
                        self.mtl.commit_count_options(NonNull::from(&mut ptr), 1, &opts);
                    }
                    self.mtl.signalDrawable(md);
                    md.present();
                    #[cfg(target_os = "ios")]
                    d3d12_metal::lifecycle::presented();
                });
                let ev: &ProtocolObject<dyn MTLEvent> = ProtocolObject::from_ref(&*self.timeline.ev);
                self.mtl.signalEvent_value(ev, seq);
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
