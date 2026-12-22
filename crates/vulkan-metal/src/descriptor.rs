//! Vulkan descriptor set layouts, pipeline layouts, descriptor pools,
//! descriptor sets, and descriptor update templates.

use crate::raytracing::VkAccelerationStructureObj;
use crate::resource::{VkBufferObj, VkImageViewObj, VkSamplerObj};
use crate::texel_buffer::VkBufferViewObj;
use crate::vk::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct LayoutBinding {
    pub binding: u32,
    pub descriptor_type: u32,
    pub descriptor_count: u32,
    pub partially_bound: bool,
    pub variable_count: bool,
    pub immutable_samplers: Vec<Arc<VkSamplerObj>>,
}

pub struct VkDescriptorSetLayoutObj {
    /// Sorted by `binding` ascending (required for Vulkan dynamic offset ordering).
    pub bindings: Vec<LayoutBinding>,
}

impl VkDescriptorSetLayoutObj {
    pub fn dynamic_bindings(&self) -> impl Iterator<Item = &LayoutBinding> {
        self.bindings.iter().filter(|b| {
            matches!(
                b.descriptor_type,
                VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC
                    | VK_DESCRIPTOR_TYPE_STORAGE_BUFFER_DYNAMIC
            )
        })
    }

    pub fn binding(&self, binding: u32) -> Option<&LayoutBinding> {
        self.bindings
            .binary_search_by_key(&binding, |b| b.binding)
            .ok()
            .map(|i| &self.bindings[i])
    }
}

pub struct VkPipelineLayoutObj {
    pub _set_layouts: Vec<Arc<VkDescriptorSetLayoutObj>>,
}

#[derive(Clone)]
pub enum DescriptorValue {
    Buffer {
        buffer: Arc<VkBufferObj>,
        offset: u64,
        range: u64,
    },
    Image {
        view: Option<Arc<VkImageViewObj>>,
        sampler: Option<Arc<VkSamplerObj>>,
    },
    AccelerationStructure(Arc<VkAccelerationStructureObj>),
    TexelBuffer(Arc<VkBufferViewObj>),
}

pub type DescriptorEntryMap = HashMap<(u32, u32), DescriptorValue>;

pub struct VkDescriptorSetObj {
    pub pool_id: u64,
    pub layout: Arc<VkDescriptorSetLayoutObj>,
    /// Allocated descriptor count for the binding with
    /// `VK_DESCRIPTOR_BINDING_VARIABLE_DESCRIPTOR_COUNT_BIT`, if any.
    pub variable_descriptor_count: Option<u32>,
    entries: Mutex<Arc<DescriptorEntryMap>>,
    has_ycbcr: AtomicBool,
}

impl VkDescriptorSetObj {
    pub fn new(
        pool_id: u64,
        layout: Arc<VkDescriptorSetLayoutObj>,
        variable_descriptor_count: Option<u32>,
    ) -> Self {
        let mut init = HashMap::new();
        for b in &layout.bindings {
            if !b.immutable_samplers.is_empty() {
                for (i, s) in b.immutable_samplers.iter().enumerate() {
                    init.insert(
                        (b.binding, i as u32),
                        DescriptorValue::Image {
                            view: None,
                            sampler: Some(Arc::clone(s)),
                        },
                    );
                }
            }
        }
        Self {
            pool_id,
            layout,
            variable_descriptor_count,
            entries: Mutex::new(Arc::new(init)),
            has_ycbcr: AtomicBool::new(false),
        }
    }

    #[inline]
    pub fn snapshot(&self) -> (Arc<DescriptorEntryMap>, bool) {
        let g = self.entries.lock().unwrap();
        (Arc::clone(&*g), self.has_ycbcr.load(Ordering::Acquire))
    }

    #[inline]
    pub fn has_ycbcr(&self) -> bool {
        self.has_ycbcr.load(Ordering::Acquire)
    }

    pub fn mutate<R>(&self, f: impl FnOnce(&mut DescriptorEntryMap) -> R) -> R {
        let mut g = self.entries.lock().unwrap();
        let map = Arc::make_mut(&mut *g);
        let out = f(map);
        let any_ycbcr = map
            .values()
            .any(|v| matches!(v, DescriptorValue::Image { view: Some(iv), .. } if iv.ycbcr.is_some()));
        self.has_ycbcr.store(any_ycbcr, Ordering::Release);
        out
    }

    pub fn allocated_count(&self, binding: u32) -> u32 {
        let Some(b) = self.layout.binding(binding) else {
            return 0;
        };
        if b.variable_count {
            self.variable_descriptor_count
                .unwrap_or(b.descriptor_count)
                .min(b.descriptor_count)
        } else {
            b.descriptor_count
        }
    }

    pub fn layout_count(&self, binding: u32) -> u32 {
        self.layout
            .binding(binding)
            .map_or(0, |b| b.descriptor_count)
    }

    pub fn is_partially_bound(&self, binding: u32) -> bool {
        self.layout
            .binding(binding)
            .is_some_and(|b| b.partially_bound)
    }

    pub fn immutable_sampler(&self, binding: u32, elem: u32) -> Option<Arc<VkSamplerObj>> {
        self.layout
            .binding(binding)
            .and_then(|b| b.immutable_samplers.get(elem as usize))
            .cloned()
    }
}

pub struct VkDescriptorPoolObj;

#[derive(Clone, Copy, Debug)]
pub struct UpdateTemplateEntry {
    pub dst_binding: u32,
    pub dst_array_element: u32,
    pub descriptor_count: u32,
    pub descriptor_type: u32,
    pub offset: usize,
    pub stride: usize,
}

pub struct VkDescriptorUpdateTemplateObj {
    pub entries: Vec<UpdateTemplateEntry>,
}
