//! Vulkan occlusion, timestamp, and acceleration-structure compacted-size query
//! pools backed by Metal 4 visibility-result buffers and `MTL4CounterHeap`s.
//!
//! Matches Apple AGX hardware ceilings:
//! - Occlusion visibility buffers are chunked at `32_768` entries (256 KiB) to
//!   avoid AGX's 15-bit `setVisibilityResultMode:offset:` hardware truncation.
//! - Direct `MTL4CounterHeap`s are chunked at `4_096` entries.

use crate::programs::statistics_programs_available;
use crate::vk::*;
use metal_core::sync::SharedEvent;
use metal_core::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::sync::{Arc, Mutex};

pub const MAX_VIS_CHUNK_ENTRIES: u32 = 32_768;
pub const MAX_COUNTER_HEAP_ENTRIES: u32 = 4_096;
pub const PIPELINE_STAT_SLOTS: u32 = 11;

pub enum QueryBacking {
    Occlusion {
        chunks: Vec<Retained<ProtocolObject<dyn MTLBuffer>>>,
    },
    Timestamp {
        heaps: Vec<Retained<ProtocolObject<dyn MTL4CounterHeap>>>,
        results: Retained<ProtocolObject<dyn MTLBuffer>>,
    },
    CompactedSize {
        results: Retained<ProtocolObject<dyn MTLBuffer>>,
    },
    PipelineStatistics {
        mask: u32,
        /// `count * PIPELINE_STAT_SLOTS` `u64` entries in bit order `0..=10`.
        results: Retained<ProtocolObject<dyn MTLBuffer>>,
    },
}

pub struct VkQueryPoolObj {
    dev: &'static Device,
    pub query_type: u32,
    pub count: u32,
    pub backing: QueryBacking,
    /// Shared `count * 8` byte buffer (`0` = unavailable, `1` = available).
    pub availability: Retained<ProtocolObject<dyn MTLBuffer>>,
    /// Latest queue timeline `(event, seq)` that wrote to this pool (for `VK_QUERY_RESULT_WAIT_BIT`).
    last_submit: Mutex<Option<(Arc<SharedEvent>, u64)>>,
}

unsafe impl Send for VkQueryPoolObj {}
unsafe impl Sync for VkQueryPoolObj {}

fn alloc_shared_u64(
    dev: &'static Device,
    entries: u32,
) -> Result<Retained<ProtocolObject<dyn MTLBuffer>>, VkResult> {
    let bytes = (entries.max(1) as usize)
        .checked_mul(8)
        .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
    let buf = dev
        .dev
        .newBufferWithLength_options(
            bytes,
            MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked,
        )
        .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
    unsafe {
        std::ptr::write_bytes(buf.contents().as_ptr() as *mut u8, 0, bytes);
    }
    dev.add_resident(ProtocolObject::from_ref(&*buf));
    Ok(buf)
}

impl VkQueryPoolObj {
    pub fn new(
        dev: &'static Device,
        query_type: u32,
        count: u32,
        pipeline_statistics: u32,
    ) -> Result<Self, VkResult> {
        if count == 0 {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        let backing = match query_type {
            VK_QUERY_TYPE_OCCLUSION => {
                let mut chunks = Vec::new();
                let mut rem = count;
                while rem > 0 {
                    let n = rem.min(MAX_VIS_CHUNK_ENTRIES);
                    chunks.push(alloc_shared_u64(dev, n)?);
                    rem -= n;
                }
                QueryBacking::Occlusion { chunks }
            }
            VK_QUERY_TYPE_TIMESTAMP => {
                let mut heaps = Vec::new();
                let mut rem = count;
                while rem > 0 {
                    let n = rem.min(MAX_COUNTER_HEAP_ENTRIES);
                    let desc = MTL4CounterHeapDescriptor::new();
                    desc.setType(MTL4CounterHeapType::Timestamp);
                    unsafe { desc.setCount(n as usize) };
                    let heap = dev
                        .dev
                        .newCounterHeapWithDescriptor_error(&desc)
                        .map_err(|_| VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
                    heaps.push(heap);
                    rem -= n;
                }
                let results = alloc_shared_u64(dev, count)?;
                QueryBacking::Timestamp { heaps, results }
            }
            VK_QUERY_TYPE_ACCELERATION_STRUCTURE_COMPACTED_SIZE_KHR => {
                let results = alloc_shared_u64(dev, count)?;
                QueryBacking::CompactedSize { results }
            }
            VK_QUERY_TYPE_PIPELINE_STATISTICS => {
                let allowed = if statistics_programs_available() {
                    VK_QUERY_PIPELINE_STATISTIC_ALL_CORE_MASK
                } else {
                    VK_QUERY_PIPELINE_STATISTIC_SUPPORTED_MASK
                };
                let unsupported = pipeline_statistics & !allowed;
                if unsupported != 0 {
                    log::warn!(
                        target: "vulkan",
                        "VK_QUERY_TYPE_PIPELINE_STATISTICS mask {pipeline_statistics:#x} requests unsupported bits {unsupported:#x} (allowed {allowed:#x})"
                    );
                    return Err(VK_ERROR_FEATURE_NOT_PRESENT);
                }
                let total = count
                    .checked_mul(PIPELINE_STAT_SLOTS)
                    .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
                let results = alloc_shared_u64(dev, total)?;
                QueryBacking::PipelineStatistics {
                    mask: pipeline_statistics,
                    results,
                }
            }
            _ => return Err(VK_ERROR_FEATURE_NOT_PRESENT),
        };
        let availability = alloc_shared_u64(dev, count)?;
        Ok(Self {
            dev,
            query_type,
            count,
            backing,
            availability,
            last_submit: Mutex::new(None),
        })
    }

    pub fn note_submit(&self, timeline: &Arc<SharedEvent>, seq: u64) {
        let mut g = self.last_submit.lock().unwrap();
        *g = Some((Arc::clone(timeline), seq));
    }

    pub fn occlusion_chunk(&self, query: u32) -> Option<(usize, &Retained<ProtocolObject<dyn MTLBuffer>>, u32)> {
        let QueryBacking::Occlusion { chunks } = &self.backing else {
            return None;
        };
        if query >= self.count {
            return None;
        }
        let idx = (query / MAX_VIS_CHUNK_ENTRIES) as usize;
        let local = query % MAX_VIS_CHUNK_ENTRIES;
        Some((idx, chunks.get(idx)?, local))
    }

    pub fn timestamp_slot(&self, query: u32) -> Option<(&Retained<ProtocolObject<dyn MTL4CounterHeap>>, usize, &Retained<ProtocolObject<dyn MTLBuffer>>, usize)> {
        let QueryBacking::Timestamp { heaps, results } = &self.backing else {
            return None;
        };
        if query >= self.count {
            return None;
        }
        let idx = (query / MAX_COUNTER_HEAP_ENTRIES) as usize;
        let local = (query % MAX_COUNTER_HEAP_ENTRIES) as usize;
        Some((heaps.get(idx)?, local, results, query as usize * 8))
    }

    pub fn result_buffer_and_offset(&self, query: u32) -> Option<(&Retained<ProtocolObject<dyn MTLBuffer>>, usize)> {
        if query >= self.count {
            return None;
        }
        match &self.backing {
            QueryBacking::Occlusion { chunks } => {
                let idx = (query / MAX_VIS_CHUNK_ENTRIES) as usize;
                let local = (query % MAX_VIS_CHUNK_ENTRIES) as usize;
                Some((chunks.get(idx)?, local * 8))
            }
            QueryBacking::Timestamp { results, .. }
            | QueryBacking::CompactedSize { results } => Some((results, query as usize * 8)),
            QueryBacking::PipelineStatistics { .. } => None,
        }
    }

    pub fn pipeline_stats_slot(
        &self,
        query: u32,
    ) -> Option<(u32, &Retained<ProtocolObject<dyn MTLBuffer>>, usize)> {
        let QueryBacking::PipelineStatistics { mask, results } = &self.backing else {
            return None;
        };
        if query >= self.count {
            return None;
        }
        Some((*mask, results, query as usize * PIPELINE_STAT_SLOTS as usize * 8))
    }

    pub fn pipeline_stats_mask(&self) -> u32 {
        match &self.backing {
            QueryBacking::PipelineStatistics { mask, .. } => *mask,
            _ => 0,
        }
    }

    pub fn values_per_query(&self) -> usize {
        match &self.backing {
            QueryBacking::PipelineStatistics { mask, .. } => mask.count_ones() as usize,
            _ => 1,
        }
    }

    /// Host-side `vkResetQueryPool`.
    pub fn reset_host(&self, first: u32, count: u32) {
        let end = first.saturating_add(count).min(self.count);
        if first >= end {
            return;
        }
        unsafe {
            let avail_ptr = self.availability.contents().as_ptr() as *mut u64;
            std::ptr::write_bytes(avail_ptr.add(first as usize), 0, (end - first) as usize);
            match &self.backing {
                QueryBacking::Occlusion { chunks } => {
                    let mut q = first;
                    while q < end {
                        let idx = (q / MAX_VIS_CHUNK_ENTRIES) as usize;
                        let local = (q % MAX_VIS_CHUNK_ENTRIES) as usize;
                        let take = (end - q).min(MAX_VIS_CHUNK_ENTRIES - local as u32) as usize;
                        let ptr = chunks[idx].contents().as_ptr() as *mut u64;
                        std::ptr::write_bytes(ptr.add(local), 0, take);
                        q += take as u32;
                    }
                }
                QueryBacking::Timestamp { results, .. }
                | QueryBacking::CompactedSize { results } => {
                    let ptr = results.contents().as_ptr() as *mut u64;
                    std::ptr::write_bytes(ptr.add(first as usize), 0, (end - first) as usize);
                }
                QueryBacking::PipelineStatistics { results, .. } => {
                    let ptr = results.contents().as_ptr() as *mut u64;
                    let stride = PIPELINE_STAT_SLOTS as usize;
                    std::ptr::write_bytes(
                        ptr.add(first as usize * stride),
                        0,
                        (end - first) as usize * stride,
                    );
                }
            }
        }
    }

    fn read_value(&self, query: u32) -> (u64, u64) {
        let Some((buf, off)) = self.result_buffer_and_offset(query) else {
            return (0, 0);
        };
        unsafe {
            let val = *((buf.contents().as_ptr() as *const u8).add(off) as *const u64);
            let avail = *((self.availability.contents().as_ptr() as *const u64).add(query as usize));
            (val, avail)
        }
    }

    /// Host-side `vkGetQueryPoolResults`.
    pub unsafe fn get_results(
        &self,
        first: u32,
        count: u32,
        data_size: usize,
        p_data: *mut std::ffi::c_void,
        stride: u64,
        flags: VkFlags,
    ) -> VkResult {
        if count == 0 {
            return VK_SUCCESS;
        }
        if p_data.is_null() || first.checked_add(count).is_none_or(|e| e > self.count) {
            return VK_ERROR_INITIALIZATION_FAILED;
        }
        let is_64 = flags & VK_QUERY_RESULT_64_BIT != 0;
        let wait = flags & VK_QUERY_RESULT_WAIT_BIT != 0;
        let with_avail = flags & VK_QUERY_RESULT_WITH_AVAILABILITY_BIT != 0;
        let partial = flags & VK_QUERY_RESULT_PARTIAL_BIT != 0;
        let elem = if is_64 { 8usize } else { 4usize };
        let val_count = self.values_per_query();
        let needed = elem * (val_count + usize::from(with_avail));
        let step = if stride == 0 { needed as u64 } else { stride };
        if (count > 1 && (step as usize) < needed)
            || ((count as usize - 1) * step as usize + needed) > data_size
        {
            return VK_ERROR_INITIALIZATION_FAILED;
        }

        if wait {
            let sub = self.last_submit.lock().unwrap().clone();
            if let Some((ev, seq)) = sub {
                if ev.completed() < seq {
                    let _ = ev.wait_cpu(seq, u64::MAX);
                }
            }
        }

        let mut all_ready = true;
        let base = p_data as *mut u8;
        for i in 0..count {
            let q = first + i;
            let dst = base.add(i as usize * step as usize);
            let ready = match &self.backing {
                QueryBacking::PipelineStatistics { mask, results } => {
                    let avail = *((self.availability.contents().as_ptr() as *const u64)
                        .add(q as usize));
                    let ready = avail != 0;
                    if ready || partial {
                        let src = (results.contents().as_ptr() as *const u64)
                            .add(q as usize * PIPELINE_STAT_SLOTS as usize);
                        let mut out_idx = 0usize;
                        for bit in 0..PIPELINE_STAT_SLOTS {
                            if (mask & (1 << bit)) != 0 {
                                let val = *src.add(bit as usize);
                                let out = dst.add(out_idx * elem);
                                if is_64 {
                                    wr(out as *mut u64, val);
                                } else {
                                    wr(out as *mut u32, val as u32);
                                }
                                out_idx += 1;
                            }
                        }
                    }
                    ready
                }
                _ => {
                    let (val, avail) = self.read_value(q);
                    let ready = avail != 0;
                    if ready || partial {
                        if is_64 {
                            wr(dst as *mut u64, val);
                        } else {
                            wr(dst as *mut u32, val as u32);
                        }
                    }
                    ready
                }
            };
            if !ready {
                all_ready = false;
            }
            if with_avail {
                let a = u64::from(ready);
                let out = dst.add(val_count * elem);
                if is_64 {
                    wr(out as *mut u64, a);
                } else {
                    wr(out as *mut u32, a as u32);
                }
            }
        }
        if all_ready {
            VK_SUCCESS
        } else {
            VK_NOT_READY
        }
    }
}

impl Drop for VkQueryPoolObj {
    fn drop(&mut self) {
        self.dev
            .remove_resident(ProtocolObject::from_ref(&*self.availability));
        match &self.backing {
            QueryBacking::Occlusion { chunks } => {
                for c in chunks {
                    self.dev.remove_resident(ProtocolObject::from_ref(&**c));
                }
            }
            QueryBacking::Timestamp { results, .. }
            | QueryBacking::CompactedSize { results }
            | QueryBacking::PipelineStatistics { results, .. } => {
                self.dev
                    .remove_resident(ProtocolObject::from_ref(&**results));
            }
        }
    }
}
