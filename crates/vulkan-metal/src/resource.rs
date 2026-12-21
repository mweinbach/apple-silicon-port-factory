//! Vulkan buffers, images, image views, and samplers backed by Metal 4 objects.

use crate::format::*;
use crate::memory::{
    VkDeviceMemoryObj, BUFFER_ALIGNMENT, MEM_TYPE_ALL_BITS, MEM_TYPE_PRIVATE, SPARSE_PAGE_BYTES,
    SPARSE_PAGE_SIZE,
};
use crate::vk::*;
use dxil_metal::spirv_metal::extensions::arrays::metal::ArraySampler;
use metal_core::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSRange;
use objc2_metal::*;
use std::sync::{Arc, OnceLock};

#[derive(Clone)]
pub struct BoundBuffer {
    pub _memory: Option<Arc<VkDeviceMemoryObj>>,
    pub mtl: Retained<ProtocolObject<dyn MTLBuffer>>,
    pub offset: u64,
}

pub struct VkBufferObj {
    dev: &'static Device,
    pub size: u64,
    pub is_sparse: bool,
    bound: OnceLock<BoundBuffer>,
    /// Placement-sparse backing buffer (created up front without `vkBindBufferMemory`).
    sparse_mtl: Option<Retained<ProtocolObject<dyn MTLBuffer>>>,
}

unsafe impl Send for VkBufferObj {}
unsafe impl Sync for VkBufferObj {}

impl VkBufferObj {
    pub fn new(dev: &'static Device, size: u64, flags: u32) -> Result<Self, VkResult> {
        if size == 0 {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        let is_sparse = flags & VK_BUFFER_CREATE_SPARSE_BINDING_BIT != 0;
        let sparse_mtl = if is_sparse {
            let aligned = size
                .checked_next_multiple_of(SPARSE_PAGE_BYTES)
                .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
            let len = usize::try_from(aligned).map_err(|_| VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
            let opts = MTLResourceOptions::StorageModePrivate
                | MTLResourceOptions::HazardTrackingModeUntracked;
            let buf = unsafe {
                dev.dev
                    .newBufferWithLength_options_placementSparsePageSize(len, opts, SPARSE_PAGE_SIZE)
            }
            .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
            dev.add_resident(ProtocolObject::from_ref(&*buf));
            Some(buf)
        } else {
            None
        };
        let bound = OnceLock::new();
        if let Some(ref b) = sparse_mtl {
            let _ = bound.set(BoundBuffer {
                _memory: None,
                mtl: b.clone(),
                offset: 0,
            });
        }
        Ok(Self {
            dev,
            size,
            is_sparse,
            bound,
            sparse_mtl,
        })
    }

    pub fn memory_requirements(&self) -> VkMemoryRequirements {
        if self.is_sparse {
            let aligned = self
                .size
                .checked_next_multiple_of(SPARSE_PAGE_BYTES)
                .unwrap_or(self.size);
            return VkMemoryRequirements {
                size: aligned,
                alignment: SPARSE_PAGE_BYTES,
                memory_type_bits: 1 << MEM_TYPE_PRIVATE,
            };
        }
        let aligned = self
            .size
            .checked_next_multiple_of(BUFFER_ALIGNMENT)
            .unwrap_or(self.size);
        VkMemoryRequirements {
            size: aligned,
            alignment: BUFFER_ALIGNMENT,
            memory_type_bits: MEM_TYPE_ALL_BITS,
        }
    }

    pub fn bind(&self, memory: Arc<VkDeviceMemoryObj>, offset: u64) -> Result<(), VkResult> {
        if self.is_sparse {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        if offset
            .checked_add(self.size)
            .is_none_or(|end| end > memory.size)
        {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        let mtl = memory.ensure_buffer()?.clone();
        self.bound
            .set(BoundBuffer {
                _memory: Some(memory),
                mtl,
                offset,
            })
            .map_err(|_| VK_ERROR_INITIALIZATION_FAILED)
    }

    pub fn binding(&self) -> Option<&BoundBuffer> {
        self.bound.get()
    }

    pub fn gpu_address(&self) -> Option<u64> {
        let b = self.bound.get()?;
        Some(b.mtl.gpuAddress().wrapping_add(b.offset))
    }
}

impl Drop for VkBufferObj {
    fn drop(&mut self) {
        if let Some(ref b) = self.sparse_mtl {
            self.dev.remove_resident(ProtocolObject::from_ref(&**b));
        }
    }
}

pub fn make_texture_descriptor(
    dev: &Device,
    image_type: u32,
    flags: u32,
    format: u32,
    extent: VkExtent3D,
    mip_levels: u32,
    array_layers: u32,
    samples: u32,
    usage: u32,
    force_shared: bool,
) -> Result<(Retained<MTLTextureDescriptor>, MTLPixelFormat), VkResult> {
    let pf = vk_format_to_mtl(format).ok_or(VK_ERROR_FORMAT_NOT_SUPPORTED)?;
    if extent.width == 0 || extent.height == 0 || extent.depth == 0 || mip_levels == 0 || array_layers == 0
    {
        return Err(VK_ERROR_INITIALIZATION_FAILED);
    }
    let samples = samples.max(1);
    let desc = MTLTextureDescriptor::new();
    desc.setPixelFormat(pf);
    unsafe {
        desc.setWidth(extent.width as usize);
        desc.setHeight(if image_type == 0 {
            1
        } else {
            extent.height as usize
        });
        desc.setDepth(if image_type == 2 {
            extent.depth as usize
        } else {
            1
        });
        desc.setMipmapLevelCount(mip_levels as usize);
    }
    let tex_type = match image_type {
        0 => {
            if array_layers > 1 {
                MTLTextureType::Type1DArray
            } else {
                MTLTextureType::Type1D
            }
        }
        1 => {
            let cube = (flags & VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT) != 0 && array_layers >= 6;
            if samples > 1 {
                if array_layers > 1 {
                    MTLTextureType::Type2DMultisampleArray
                } else {
                    MTLTextureType::Type2DMultisample
                }
            } else if cube && array_layers % 6 == 0 {
                if array_layers == 6 {
                    MTLTextureType::TypeCube
                } else {
                    MTLTextureType::TypeCubeArray
                }
            } else if array_layers > 1 {
                MTLTextureType::Type2DArray
            } else {
                MTLTextureType::Type2D
            }
        }
        2 => MTLTextureType::Type3D,
        _ => return Err(VK_ERROR_INITIALIZATION_FAILED),
    };
    desc.setTextureType(tex_type);
    unsafe {
        if tex_type == MTLTextureType::TypeCubeArray {
            desc.setArrayLength((array_layers / 6) as usize);
        } else if matches!(
            tex_type,
            MTLTextureType::Type1DArray
                | MTLTextureType::Type2DArray
                | MTLTextureType::Type2DMultisampleArray
        ) {
            desc.setArrayLength(array_layers as usize);
        } else {
            desc.setArrayLength(1);
        }
        desc.setSampleCount(samples as usize);
    }

    let is_sparse = flags & VK_IMAGE_CREATE_SPARSE_BINDING_BIT != 0;
    let mut mtl_usage = MTLTextureUsage::empty();
    if usage
        & (VK_IMAGE_USAGE_SAMPLED_BIT
            | VK_IMAGE_USAGE_INPUT_ATTACHMENT_BIT
            | VK_IMAGE_USAGE_TRANSFER_SRC_BIT)
        != 0
    {
        mtl_usage |= MTLTextureUsage::ShaderRead;
    }
    if usage & VK_IMAGE_USAGE_STORAGE_BIT != 0 && !vk_is_compressed(format) && !vk_is_srgb_format(format) {
        mtl_usage |= MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead;
    }
    if usage & (VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT) != 0 {
        mtl_usage |= MTLTextureUsage::RenderTarget;
    }
    // `vkCmdBlitImage` and `vkCmdResolveImage` render into `TRANSFER_DST` targets.
    if usage & VK_IMAGE_USAGE_TRANSFER_DST_BIT != 0
        && !vk_is_compressed(format)
        && format != 123
        && (!vk_is_depth_stencil(format) || !vk_is_stencil_format(format) || vk_is_depth_format(format))
    {
        mtl_usage |= MTLTextureUsage::RenderTarget;
    }
    // Always allow view reinterpretation on non-depth/non-compressed textures so sRGB/linear
    // image views work cleanly.
    if !vk_is_depth_stencil(format) && samples == 1 && !vk_is_compressed(format) {
        mtl_usage |= MTLTextureUsage::PixelFormatView;
    }
    if mtl_usage.is_empty() {
        mtl_usage = MTLTextureUsage::ShaderRead;
    }
    desc.setUsage(mtl_usage);

    let must_private = vk_is_depth_stencil(format) || samples > 1 || is_sparse;
    let storage = if must_private || (!force_shared && !dev.unified_memory) {
        MTLStorageMode::Private
    } else {
        MTLStorageMode::Shared
    };
    desc.setStorageMode(storage);
    if is_sparse {
        desc.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
        desc.setPlacementSparsePageSize(SPARSE_PAGE_SIZE);
    }
    Ok((desc, pf))
}

pub fn image_memory_requirements(
    dev: &Device,
    ci: &VkImageCreateInfo,
) -> Result<VkMemoryRequirements, VkResult> {
    let (desc, _) = make_texture_descriptor(
        dev,
        ci.image_type,
        ci.flags,
        ci.format,
        ci.extent,
        ci.mip_levels,
        ci.array_layers,
        ci.samples,
        ci.usage,
        true,
    )?;
    let sa = dev.dev.heapTextureSizeAndAlignWithDescriptor(&desc);
    let is_sparse = ci.flags & VK_IMAGE_CREATE_SPARSE_BINDING_BIT != 0;
    let (size, align, bits) = if is_sparse {
        let s = (sa.size as u64)
            .max(SPARSE_PAGE_BYTES)
            .next_multiple_of(SPARSE_PAGE_BYTES);
        (s, SPARSE_PAGE_BYTES, 1 << MEM_TYPE_PRIVATE)
    } else {
        ((sa.size as u64).max(256), (sa.align as u64).max(256), MEM_TYPE_ALL_BITS)
    };
    Ok(VkMemoryRequirements {
        size,
        alignment: align,
        memory_type_bits: bits,
    })
}

pub struct VkImageObj {
    dev: &'static Device,
    pub flags: u32,
    pub image_type: u32,
    pub format: u32,
    pub mtl_format: MTLPixelFormat,
    pub extent: VkExtent3D,
    pub mip_levels: u32,
    pub array_layers: u32,
    pub samples: u32,
    pub tiling: u32,
    pub usage: u32,
    pub owns_residency: bool,
    pub texture: OnceLock<Retained<ProtocolObject<dyn MTLTexture>>>,
    memory: OnceLock<Arc<VkDeviceMemoryObj>>,
}

unsafe impl Send for VkImageObj {}
unsafe impl Sync for VkImageObj {}

impl VkImageObj {
    pub fn new(dev: &'static Device, ci: &VkImageCreateInfo) -> Result<Self, VkResult> {
        let (desc, mtl_format) = make_texture_descriptor(
            dev,
            ci.image_type,
            ci.flags,
            ci.format,
            ci.extent,
            ci.mip_levels,
            ci.array_layers,
            ci.samples,
            ci.usage,
            true,
        )?;
        let texture = OnceLock::new();
        if ci.flags & VK_IMAGE_CREATE_SPARSE_BINDING_BIT != 0 {
            let tex = dev
                .dev
                .newTextureWithDescriptor(&desc)
                .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
            dev.add_resident(ProtocolObject::from_ref(&*tex));
            let _ = texture.set(tex);
        }
        Ok(Self {
            dev,
            flags: ci.flags,
            image_type: ci.image_type,
            format: ci.format,
            mtl_format,
            extent: ci.extent,
            mip_levels: ci.mip_levels,
            array_layers: ci.array_layers,
            samples: ci.samples.max(1),
            tiling: ci.tiling,
            usage: ci.usage,
            owns_residency: true,
            texture,
            memory: OnceLock::new(),
        })
    }

    pub fn is_sparse(&self) -> bool {
        self.flags & VK_IMAGE_CREATE_SPARSE_BINDING_BIT != 0
    }

    pub fn sparse_memory_requirements(&self) -> VkSparseImageMemoryRequirements {
        let tile = unsafe {
            self.dev
                .dev
                .sparseTileSizeWithTextureType_pixelFormat_sampleCount_sparsePageSize(
                    self.mtl()
                        .map(|t| t.textureType())
                        .unwrap_or(MTLTextureType::Type2D),
                    self.mtl_format,
                    self.samples.max(1) as usize,
                    SPARSE_PAGE_SIZE,
                )
        };
        let first_tail = self
            .mtl()
            .map(|t| t.firstMipmapInTail() as u32)
            .unwrap_or(self.mip_levels);
        let tail_size = self.mtl().map(|t| t.tailSizeInBytes() as u64).unwrap_or(0);
        let aspect = if vk_is_depth_stencil(self.format) {
            let mut m = 0;
            if vk_is_depth_format(self.format) {
                m |= VK_IMAGE_ASPECT_DEPTH_BIT;
            }
            if vk_is_stencil_format(self.format) {
                m |= VK_IMAGE_ASPECT_STENCIL_BIT;
            }
            m
        } else {
            VK_IMAGE_ASPECT_COLOR_BIT
        };
        let aligned_tail = tail_size.next_multiple_of(SPARSE_PAGE_BYTES);
        VkSparseImageMemoryRequirements {
            format_properties: VkSparseImageFormatProperties {
                aspect_mask: aspect,
                image_granularity: VkExtent3D {
                    width: tile.width.max(1) as u32,
                    height: tile.height.max(1) as u32,
                    depth: tile.depth.max(1) as u32,
                },
                flags: 0,
            },
            image_mip_tail_first_lod: first_tail,
            image_mip_tail_size: aligned_tail,
            image_mip_tail_offset: 0,
            image_mip_tail_stride: if self.array_layers > 1 { aligned_tail } else { 0 },
        }
    }

    pub fn new_owned_swapchain(
        dev: &'static Device,
        format: u32,
        width: u32,
        height: u32,
        usage: u32,
    ) -> Result<Self, VkResult> {
        let extent = VkExtent3D {
            width,
            height,
            depth: 1,
        };
        let (desc, mtl_format) = make_texture_descriptor(
            dev,
            1,
            0,
            format,
            extent,
            1,
            1,
            1,
            usage | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
            true,
        )?;
        let tex = dev
            .dev
            .newTextureWithDescriptor(&desc)
            .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
        dev.add_resident(ProtocolObject::from_ref(&*tex));
        let obj = Self {
            dev,
            flags: 0,
            image_type: 1,
            format,
            mtl_format,
            extent,
            mip_levels: 1,
            array_layers: 1,
            samples: 1,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage,
            owns_residency: true,
            texture: OnceLock::new(),
            memory: OnceLock::new(),
        };
        let _ = obj.texture.set(tex);
        Ok(obj)
    }

    pub fn memory_requirements(&self) -> VkMemoryRequirements {
        let (desc, _) = make_texture_descriptor(
            self.dev,
            self.image_type,
            self.flags,
            self.format,
            self.extent,
            self.mip_levels,
            self.array_layers,
            self.samples,
            self.usage,
            true,
        )
        .expect("validated on VkImage creation");
        let sa = self.dev.dev.heapTextureSizeAndAlignWithDescriptor(&desc);
        if self.is_sparse() {
            return VkMemoryRequirements {
                size: (sa.size as u64)
                    .max(SPARSE_PAGE_BYTES)
                    .next_multiple_of(SPARSE_PAGE_BYTES),
                alignment: SPARSE_PAGE_BYTES,
                memory_type_bits: 1 << MEM_TYPE_PRIVATE,
            };
        }
        VkMemoryRequirements {
            size: (sa.size as u64).max(256),
            alignment: (sa.align as u64).max(256),
            memory_type_bits: MEM_TYPE_ALL_BITS,
        }
    }

    pub fn bind(&self, memory: Arc<VkDeviceMemoryObj>, offset: u64) -> Result<(), VkResult> {
        let (desc, _) = make_texture_descriptor(
            self.dev,
            self.image_type,
            self.flags,
            self.format,
            self.extent,
            self.mip_levels,
            self.array_layers,
            self.samples,
            self.usage,
            memory.host_visible,
        )?;
        // Linear host-visible 2D textures bind directly onto the memory's shared MTLBuffer when possible.
        let tex = if self.tiling == VK_IMAGE_TILING_LINEAR
            && memory.host_visible
            && self.image_type == 1
            && self.mip_levels == 1
            && self.array_layers == 1
            && self.samples == 1
            && !vk_is_depth_stencil(self.format)
            && !vk_is_compressed(self.format)
        {
            if let Some((bpb, _, _)) = vk_format_block_info(self.format) {
                let raw_row = self.extent.width as usize * bpb as usize;
                let align = self.dev.dev.minimumLinearTextureAlignmentForPixelFormat(self.mtl_format).max(16);
                let bpr = raw_row.next_multiple_of(align);
                let needed = bpr as u64 * self.extent.height as u64;
                if offset.checked_add(needed).is_some_and(|e| e <= memory.size) {
                    let buf = memory.ensure_buffer()?;
                    buf.newTextureWithDescriptor_offset_bytesPerRow(&desc, offset as usize, bpr)
                        .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?
                } else {
                    self.dev
                        .dev
                        .newTextureWithDescriptor(&desc)
                        .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?
                }
            } else {
                self.dev
                    .dev
                    .newTextureWithDescriptor(&desc)
                    .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?
            }
        } else {
            self.dev
                .dev
                .newTextureWithDescriptor(&desc)
                .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?
        };
        if self.texture.set(tex).is_err() {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        if let Some(stored) = self.texture.get() {
            self.dev.add_resident(ProtocolObject::from_ref(&**stored));
        }
        let _ = self.memory.set(memory);
        Ok(())
    }

    pub fn mtl(&self) -> Option<&Retained<ProtocolObject<dyn MTLTexture>>> {
        self.texture.get()
    }
}

impl Drop for VkImageObj {
    fn drop(&mut self) {
        if self.owns_residency {
            if let Some(tex) = self.texture.get() {
                self.dev.remove_resident(ProtocolObject::from_ref(&**tex));
            }
        }
    }
}

pub struct VkImageViewObj {
    pub _image: Arc<VkImageObj>,
    pub texture: Retained<ProtocolObject<dyn MTLTexture>>,
}

unsafe impl Send for VkImageViewObj {}
unsafe impl Sync for VkImageViewObj {}

impl VkImageViewObj {
    pub fn new(image: Arc<VkImageObj>, ci: &VkImageViewCreateInfo) -> Result<Self, VkResult> {
        let base_tex = image.mtl().ok_or(VK_ERROR_INITIALIZATION_FAILED)?;
        let mtl_format = vk_format_to_mtl(ci.format).ok_or(VK_ERROR_FORMAT_NOT_SUPPORTED)?;
        let r = ci.subresource_range;
        let base_mip = r.base_mip_level;
        let level_count = if r.level_count == VK_REMAINING_MIP_LEVELS {
            image.mip_levels.saturating_sub(base_mip)
        } else {
            r.level_count
        };
        let base_layer = r.base_array_layer;
        let layer_count = if r.layer_count == VK_REMAINING_ARRAY_LAYERS {
            image.array_layers.saturating_sub(base_layer)
        } else {
            r.layer_count
        };
        let view_type = match ci.view_type {
            0 => MTLTextureType::Type1D,
            1 => {
                if image.samples > 1 {
                    MTLTextureType::Type2DMultisample
                } else {
                    MTLTextureType::Type2D
                }
            }
            2 => MTLTextureType::Type3D,
            3 => MTLTextureType::TypeCube,
            4 => MTLTextureType::Type1DArray,
            5 => {
                if image.samples > 1 {
                    MTLTextureType::Type2DMultisampleArray
                } else {
                    MTLTextureType::Type2DArray
                }
            }
            6 => MTLTextureType::TypeCubeArray,
            _ => return Err(VK_ERROR_INITIALIZATION_FAILED),
        };

        let same_whole = mtl_format == image.mtl_format
            && view_type == base_tex.textureType()
            && base_mip == 0
            && level_count == image.mip_levels
            && base_layer == 0
            && layer_count == image.array_layers
            && vk_swizzle_is_identity(ci.components);

        let texture = if same_whole {
            base_tex.clone()
        } else {
            let levels = NSRange {
                location: base_mip as usize,
                length: level_count.max(1) as usize,
            };
            let slices = NSRange {
                location: base_layer as usize,
                length: layer_count.max(1) as usize,
            };
            let swizzle = MTLTextureSwizzleChannels {
                red: vk_swizzle(ci.components.r, MTLTextureSwizzle::Red),
                green: vk_swizzle(ci.components.g, MTLTextureSwizzle::Green),
                blue: vk_swizzle(ci.components.b, MTLTextureSwizzle::Blue),
                alpha: vk_swizzle(ci.components.a, MTLTextureSwizzle::Alpha),
            };
            unsafe {
                if vk_swizzle_is_identity(ci.components) {
                    base_tex.newTextureViewWithPixelFormat_textureType_levels_slices(
                        mtl_format, view_type, levels, slices,
                    )
                } else {
                    base_tex.newTextureViewWithPixelFormat_textureType_levels_slices_swizzle(
                        mtl_format, view_type, levels, slices, swizzle,
                    )
                }
            }
            .ok_or(VK_ERROR_FORMAT_NOT_SUPPORTED)?
        };
        Ok(Self {
            _image: image,
            texture,
        })
    }
}

pub struct VkSamplerObj {
    pub mtl: Retained<ProtocolObject<dyn MTLSamplerState>>,
    pub array: ArraySampler,
}

unsafe impl Send for VkSamplerObj {}
unsafe impl Sync for VkSamplerObj {}

impl VkSamplerObj {
    pub fn new(dev: &Device, ci: &VkSamplerCreateInfo) -> Result<Self, VkResult> {
        let desc = MTLSamplerDescriptor::new();
        desc.setSupportArgumentBuffers(true);
        desc.setMagFilter(vk_min_mag_filter(ci.mag_filter));
        desc.setMinFilter(vk_min_mag_filter(ci.min_filter));
        desc.setMipFilter(if ci.max_lod <= 0.25 && ci.min_lod == 0.0 && ci.mipmap_mode == 0 {
            MTLSamplerMipFilter::NotMipmapped
        } else {
            vk_mip_filter(ci.mipmap_mode)
        });
        desc.setSAddressMode(vk_address_mode(ci.address_mode_u));
        desc.setTAddressMode(vk_address_mode(ci.address_mode_v));
        desc.setRAddressMode(vk_address_mode(ci.address_mode_w));
        let aniso = if ci.anisotropy_enable != 0 {
            (ci.max_anisotropy.round() as usize).clamp(1, 16)
        } else {
            1
        };
        desc.setMaxAnisotropy(aniso);
        desc.setNormalizedCoordinates(ci.unnormalized_coordinates == 0);
        desc.setLodMinClamp(ci.min_lod.max(0.0));
        desc.setLodMaxClamp(ci.max_lod.max(ci.min_lod.max(0.0)));
        if ci.compare_enable != 0 {
            desc.setCompareFunction(vk_compare_op(ci.compare_op));
        }
        #[cfg(target_os = "macos")]
        {
            let bc = match ci.border_color {
                0 | 1 => MTLSamplerBorderColor::TransparentBlack,
                2 | 3 => MTLSamplerBorderColor::OpaqueBlack,
                _ => MTLSamplerBorderColor::OpaqueWhite,
            };
            desc.setBorderColor(bc);
        }
        let comparison = ci.compare_enable != 0;
        let array = ArraySampler::new(&dev.dev, &desc, comparison)
            .map_err(|_| VK_ERROR_OUT_OF_HOST_MEMORY)?;
        let mtl = dev
            .dev
            .newSamplerStateWithDescriptor(&desc)
            .ok_or(VK_ERROR_OUT_OF_HOST_MEMORY)?;
        Ok(Self { mtl, array })
    }
}
