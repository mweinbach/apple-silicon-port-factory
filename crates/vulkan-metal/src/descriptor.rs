//! Vulkan descriptor set layouts, pipeline layouts, descriptor pools, and descriptor sets.

use crate::resource::{VkBufferObj, VkImageViewObj, VkSamplerObj};
use crate::vk::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct LayoutBinding {
    pub binding: u32,
    pub descriptor_type: u32,
    pub descriptor_count: u32,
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
}

pub struct VkDescriptorSetObj {
    pub pool_id: u64,
    pub layout: Arc<VkDescriptorSetLayoutObj>,
    pub entries: Mutex<HashMap<(u32, u32), DescriptorValue>>,
}

impl VkDescriptorSetObj {
    pub fn new(pool_id: u64, layout: Arc<VkDescriptorSetLayoutObj>) -> Self {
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
            entries: Mutex::new(init),
        }
    }

    pub fn immutable_sampler(&self, binding: u32, elem: u32) -> Option<Arc<VkSamplerObj>> {
        self.layout
            .bindings
            .iter()
            .find(|b| b.binding == binding)
            .and_then(|b| b.immutable_samplers.get(elem as usize))
            .cloned()
    }
}

pub struct VkDescriptorPoolObj;
