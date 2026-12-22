//! Vulkan device memory allocations on Apple Silicon unified memory.
//!
//! Shares `metal-core`'s global [`MTLResidencySet`] via `Device::add_resident` /
//! `remove_resident` so every buffer and image is made resident before commit.

use crate::vk::*;
use metal_core::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub const MEM_TYPE_PRIVATE: u32 = 2;
pub const MEM_TYPE_LAZILY_ALLOCATED: u32 = 3;
pub const MEM_TYPE_COUNT: u32 = 4;
/// Non-lazy memory types (`0..=2`); add `1 << MEM_TYPE_LAZILY_ALLOCATED` for transient attachments.
pub const MEM_TYPE_ALL_BITS: u32 = (1 << 3) - 1;
pub const BUFFER_ALIGNMENT: u64 = 256;
pub const SPARSE_PAGE_BYTES: u64 = 64 * 1024;
pub const SPARSE_PAGE_SIZE: MTLSparsePageSize = MTLSparsePageSize::Size64;

pub fn memory_properties(dev: &Device) -> VkPhysicalDeviceMemoryProperties {
    let mut p = VkPhysicalDeviceMemoryProperties::default();
    p.memory_heap_count = 1;
    p.memory_heaps[0] = VkMemoryHeap {
        size: dev.reported_vram().max(256 << 20),
        flags: VK_MEMORY_HEAP_DEVICE_LOCAL_BIT,
    };
    p.memory_type_count = MEM_TYPE_COUNT;
    p.memory_types[0] = VkMemoryType {
        property_flags: VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT
            | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT
            | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
        heap_index: 0,
    };
    p.memory_types[1] = VkMemoryType {
        property_flags: VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT
            | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT
            | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT
            | VK_MEMORY_PROPERTY_HOST_CACHED_BIT,
        heap_index: 0,
    };
    p.memory_types[2] = VkMemoryType {
        property_flags: VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
        heap_index: 0,
    };
    p.memory_types[3] = VkMemoryType {
        property_flags: VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT
            | VK_MEMORY_PROPERTY_LAZILY_ALLOCATED_BIT,
        heap_index: 0,
    };
    p
}

pub struct VkDeviceMemoryObj {
    dev: &'static Device,
    pub size: u64,
    pub host_visible: bool,
    pub lazily_allocated: bool,
    mapped: AtomicBool,
    /// Lazily instantiated backing buffer (allocated on `vkBindBufferMemory` or `vkMapMemory`,
    /// so image-only allocations do not waste duplicate storage alongside their `MTLTexture`).
    buffer: OnceLock<Retained<ProtocolObject<dyn MTLBuffer>>>,
    /// Lazily instantiated placement-sparse `MTLHeap` for `vkQueueBindSparse` tile bindings.
    sparse_heap: OnceLock<Retained<ProtocolObject<dyn MTLHeap>>>,
}

unsafe impl Send for VkDeviceMemoryObj {}
unsafe impl Sync for VkDeviceMemoryObj {}

impl VkDeviceMemoryObj {
    pub fn new(dev: &'static Device, size: u64, memory_type: u32) -> Result<Self, VkResult> {
        if memory_type >= MEM_TYPE_COUNT {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        if size == 0 {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        let max_buf = dev.dev.maxBufferLength() as u64;
        if size > max_buf.max(dev.reported_vram()) {
            return Err(VK_ERROR_OUT_OF_DEVICE_MEMORY);
        }
        let host_visible = memory_type < MEM_TYPE_PRIVATE;
        let lazily_allocated = memory_type == MEM_TYPE_LAZILY_ALLOCATED;
        let obj = Self {
            dev,
            size,
            host_visible,
            lazily_allocated,
            mapped: AtomicBool::new(false),
            buffer: OnceLock::new(),
            sparse_heap: OnceLock::new(),
        };
        Ok(obj)
    }

    pub fn ensure_buffer(&self) -> Result<&Retained<ProtocolObject<dyn MTLBuffer>>, VkResult> {
        if self.lazily_allocated {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        if let Some(b) = self.buffer.get() {
            return Ok(b);
        }
        let opts = if self.host_visible {
            MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked
        } else {
            MTLResourceOptions::StorageModePrivate | MTLResourceOptions::HazardTrackingModeUntracked
        };
        let len = usize::try_from(self.size).map_err(|_| VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
        let buf = self
            .dev
            .dev
            .newBufferWithLength_options(len, opts)
            .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
        let inserted = self.buffer.set(buf);
        if inserted.is_ok() {
            if let Some(stored) = self.buffer.get() {
                self.dev.add_resident(ProtocolObject::from_ref(&**stored));
            }
        }
        Ok(self.buffer.get().unwrap())
    }

    pub fn ensure_placement_heap(&self) -> Result<&Retained<ProtocolObject<dyn MTLHeap>>, VkResult> {
        if let Some(h) = self.sparse_heap.get() {
            return Ok(h);
        }
        let aligned = self
            .size
            .checked_next_multiple_of(SPARSE_PAGE_BYTES)
            .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
        let len = usize::try_from(aligned).map_err(|_| VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
        let desc = MTLHeapDescriptor::new();
        desc.setType(MTLHeapType::Placement);
        desc.setStorageMode(MTLStorageMode::Private);
        desc.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
        desc.setSize(len);
        desc.setMaxCompatiblePlacementSparsePageSize(SPARSE_PAGE_SIZE);
        let heap = self
            .dev
            .dev
            .newHeapWithDescriptor(&desc)
            .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
        if self.sparse_heap.set(heap).is_ok() {
            if let Some(stored) = self.sparse_heap.get() {
                self.dev.add_resident(ProtocolObject::from_ref(&**stored));
            }
        }
        Ok(self.sparse_heap.get().unwrap())
    }

    pub fn map(&self, offset: u64, size: u64) -> Result<*mut c_void, VkResult> {
        if !self.host_visible || offset > self.size {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        if size != VK_WHOLE_SIZE && (size == 0 || offset.checked_add(size).is_none_or(|e| e > self.size))
        {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        let buf = self.ensure_buffer()?;
        self.mapped.store(true, Ordering::Release);
        let base = buf.contents().as_ptr() as *mut u8;
        Ok(unsafe { base.add(offset as usize) as *mut c_void })
    }

    pub fn unmap(&self) {
        self.mapped.store(false, Ordering::Release);
    }
}

impl Drop for VkDeviceMemoryObj {
    fn drop(&mut self) {
        if let Some(buf) = self.buffer.get() {
            self.dev.remove_resident(ProtocolObject::from_ref(&**buf));
        }
        if let Some(heap) = self.sparse_heap.get() {
            self.dev.remove_resident(ProtocolObject::from_ref(&**heap));
        }
    }
}
