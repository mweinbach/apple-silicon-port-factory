//! Vulkan buffers, images, image views, and samplers backed by Metal 4 objects.

use crate::device::supports_image_view_min_lod;
use crate::format::*;
use crate::memory::{
    VkDeviceMemoryObj, BUFFER_ALIGNMENT, MEM_TYPE_ALL_BITS, MEM_TYPE_LAZILY_ALLOCATED,
    MEM_TYPE_PRIVATE, SPARSE_PAGE_BYTES, SPARSE_PAGE_SIZE,
};
use crate::vk::*;
use dxil_metal::spirv_metal::extensions::arrays::metal::ArraySampler;
use metal_core::{m41, Device};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSRange;
use objc2_metal::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Retains `VkDeviceMemoryObj` backing currently mapped into a sparse resource's
/// tile ranges/regions so unmaps and resource drops release memory once retired.
#[derive(Default)]
pub(crate) struct SparseBindings {
    /// Non-overlapping `(start_tile, end_tile, memory)` ranges (buffers and opaque tails).
    ranges: Vec<(usize, usize, Arc<VkDeviceMemoryObj>)>,
    /// Per-tile `(mip, slice, tx, ty, tz)` mappings for sparse images.
    tiles: HashMap<(u32, u32, u32, u32, u32), Arc<VkDeviceMemoryObj>>,
}

impl SparseBindings {
    pub(crate) fn update_range(
        &mut self,
        start: usize,
        len: usize,
        mem: Option<Arc<VkDeviceMemoryObj>>,
        retired: &mut Vec<Arc<VkDeviceMemoryObj>>,
    ) {
        if len == 0 {
            return;
        }
        let end = start.saturating_add(len);
        let mut next = Vec::with_capacity(self.ranges.len() + 2);
        for (rs, re, rm) in self.ranges.drain(..) {
            if re <= start || rs >= end {
                next.push((rs, re, rm));
            } else {
                if rs < start {
                    next.push((rs, start, Arc::clone(&rm)));
                }
                if re > end {
                    next.push((end, re, Arc::clone(&rm)));
                }
                retired.push(rm);
            }
        }
        if let Some(m) = mem {
            next.push((start, end, m));
        }
        self.ranges = next;
    }

    pub(crate) fn update_tiles(
        &mut self,
        mip: u32,
        slice: u32,
        ox: u32,
        oy: u32,
        oz: u32,
        sx: u32,
        sy: u32,
        sz: u32,
        mem: Option<Arc<VkDeviceMemoryObj>>,
        retired: &mut Vec<Arc<VkDeviceMemoryObj>>,
    ) {
        for dz in 0..sz {
            for dy in 0..sy {
                for dx in 0..sx {
                    let key = (mip, slice, ox + dx, oy + dy, oz + dz);
                    let prev = match &mem {
                        Some(m) => self.tiles.insert(key, Arc::clone(m)),
                        None => self.tiles.remove(&key),
                    };
                    if let Some(p) = prev {
                        retired.push(p);
                    }
                }
            }
        }
    }
}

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
    pub(crate) sparse_bindings: Mutex<SparseBindings>,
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
            sparse_bindings: Mutex::new(SparseBindings::default()),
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

#[allow(clippy::too_many_arguments)]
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
    tiling: u32,
    host_visible: bool,
    lazily_allocated: bool,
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
    // Only enable `PixelFormatView` when the image explicitly declares
    // `VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT` so Apple AGX keeps lossless bandwidth
    // compression enabled on immutable render targets and sampled textures.
    let is_transient = (usage & VK_IMAGE_USAGE_TRANSIENT_ATTACHMENT_BIT) != 0
        && lazily_allocated
        && !is_sparse
        && tiling == VK_IMAGE_TILING_OPTIMAL
        && (usage
            & (VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT))
            != 0;
    if !is_transient
        && (flags & VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT) != 0
        && !vk_is_depth_stencil(format)
        && samples == 1
        && !vk_is_compressed(format)
    {
        mtl_usage |= MTLTextureUsage::PixelFormatView;
    }
    if is_transient {
        mtl_usage = MTLTextureUsage::RenderTarget;
    } else if mtl_usage.is_empty() {
        mtl_usage = MTLTextureUsage::ShaderRead;
    }
    desc.setUsage(mtl_usage);

    let must_private = vk_is_depth_stencil(format)
        || samples > 1
        || is_sparse
        || tiling == VK_IMAGE_TILING_OPTIMAL
        || !host_visible;
    let storage = if is_transient {
        MTLStorageMode::Memoryless
    } else if must_private || !dev.unified_memory {
        MTLStorageMode::Private
    } else {
        MTLStorageMode::Shared
    };
    desc.setStorageMode(storage);
    desc.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
    if is_sparse {
        desc.setPlacementSparsePageSize(SPARSE_PAGE_SIZE);
    }
    Ok((desc, pf))
}

pub fn ycbcr_plane_index(aspect: u32) -> Option<usize> {
    match aspect {
        a if a & VK_IMAGE_ASPECT_PLANE_0_BIT != 0 => Some(0),
        a if a & VK_IMAGE_ASPECT_PLANE_1_BIT != 0 => Some(1),
        a if a & VK_IMAGE_ASPECT_PLANE_2_BIT != 0 => Some(2),
        _ => None,
    }
}

fn make_plane_descriptor(
    dev: &Device,
    plane: YcbcrPlane,
    extent: VkExtent3D,
    mip_levels: u32,
    array_layers: u32,
    host_visible: bool,
) -> Retained<MTLTextureDescriptor> {
    let desc = MTLTextureDescriptor::new();
    desc.setPixelFormat(plane.mtl_format);
    unsafe {
        desc.setWidth(extent.width.div_ceil(plane.div_x).max(1) as usize);
        desc.setHeight(extent.height.div_ceil(plane.div_y).max(1) as usize);
        desc.setDepth(1);
        desc.setMipmapLevelCount(mip_levels.max(1) as usize);
        desc.setSampleCount(1);
        if array_layers > 1 {
            desc.setTextureType(MTLTextureType::Type2DArray);
            desc.setArrayLength(array_layers as usize);
        } else {
            desc.setTextureType(MTLTextureType::Type2D);
            desc.setArrayLength(1);
        }
    }
    desc.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
    desc.setStorageMode(if host_visible && dev.unified_memory {
        MTLStorageMode::Shared
    } else {
        MTLStorageMode::Private
    });
    desc.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
    desc
}

pub fn image_memory_requirements(
    dev: &Device,
    ci: &VkImageCreateInfo,
) -> Result<VkMemoryRequirements, VkResult> {
    if let Some(yi) = vk_ycbcr_format_info(ci.format) {
        let mut total = 0u64;
        let mut max_align = 256u64;
        for p in 0..yi.plane_count {
            let desc = make_plane_descriptor(
                dev,
                yi.planes[p],
                ci.extent,
                ci.mip_levels,
                ci.array_layers,
                true,
            );
            let sa = dev.dev.heapTextureSizeAndAlignWithDescriptor(&desc);
            let a = (sa.align as u64).max(256);
            max_align = max_align.max(a);
            total = total.next_multiple_of(a) + (sa.size as u64).max(256);
        }
        return Ok(VkMemoryRequirements {
            size: total.max(256),
            alignment: max_align,
            memory_type_bits: MEM_TYPE_ALL_BITS,
        });
    }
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
        ci.tiling,
        false,
        false,
    )?;
    let sa = dev.dev.heapTextureSizeAndAlignWithDescriptor(&desc);
    let is_sparse = ci.flags & VK_IMAGE_CREATE_SPARSE_BINDING_BIT != 0;
    let transient_bit = if !is_sparse
        && ci.tiling == VK_IMAGE_TILING_OPTIMAL
        && ci.usage & VK_IMAGE_USAGE_TRANSIENT_ATTACHMENT_BIT != 0
        && ci.usage
            & (VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT)
            != 0
    {
        1 << MEM_TYPE_LAZILY_ALLOCATED
    } else {
        0
    };
    let (size, align, bits) = if is_sparse {
        let s = (sa.size as u64)
            .max(SPARSE_PAGE_BYTES)
            .next_multiple_of(SPARSE_PAGE_BYTES);
        (s, SPARSE_PAGE_BYTES, 1 << MEM_TYPE_PRIVATE)
    } else {
        (
            (sa.size as u64).max(256),
            (sa.align as u64).max(256),
            MEM_TYPE_ALL_BITS | transient_bit,
        )
    };
    Ok(VkMemoryRequirements {
        size,
        alignment: align,
        memory_type_bits: bits,
    })
}

pub struct VkImageObj {
    pub(crate) dev: &'static Device,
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
    planes: [OnceLock<Retained<ProtocolObject<dyn MTLTexture>>>; 3],
    plane_memories: [OnceLock<Arc<VkDeviceMemoryObj>>; 3],
    pub ycbcr_gen: AtomicU64,
    pub host_linear: AtomicBool,
    pub(crate) sparse_bindings: Mutex<SparseBindings>,
}

unsafe impl Send for VkImageObj {}
unsafe impl Sync for VkImageObj {}

impl VkImageObj {
    pub fn new(dev: &'static Device, ci: &VkImageCreateInfo) -> Result<Self, VkResult> {
        if let Some(yi) = vk_ycbcr_format_info(ci.format) {
            if ci.image_type != 1
                || ci.samples.max(1) != 1
                || ci.flags & VK_IMAGE_CREATE_SPARSE_BINDING_BIT != 0
                || ci.extent.width == 0
                || ci.extent.height == 0
                || ci.mip_levels == 0
                || ci.array_layers == 0
            {
                return Err(VK_ERROR_FORMAT_NOT_SUPPORTED);
            }
            return Ok(Self {
                dev,
                flags: ci.flags,
                image_type: ci.image_type,
                format: ci.format,
                mtl_format: yi.planes[0].mtl_format,
                extent: ci.extent,
                mip_levels: ci.mip_levels,
                array_layers: ci.array_layers,
                samples: 1,
                tiling: ci.tiling,
                usage: ci.usage,
                owns_residency: true,
                texture: OnceLock::new(),
                memory: OnceLock::new(),
                planes: [OnceLock::new(), OnceLock::new(), OnceLock::new()],
                plane_memories: [OnceLock::new(), OnceLock::new(), OnceLock::new()],
                ycbcr_gen: AtomicU64::new(1),
                host_linear: AtomicBool::new(false),
                sparse_bindings: Mutex::new(SparseBindings::default()),
            });
        }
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
            ci.tiling,
            false,
            false,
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
            planes: [OnceLock::new(), OnceLock::new(), OnceLock::new()],
            plane_memories: [OnceLock::new(), OnceLock::new(), OnceLock::new()],
            ycbcr_gen: AtomicU64::new(0),
            host_linear: AtomicBool::new(false),
            sparse_bindings: Mutex::new(SparseBindings::default()),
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
            VK_IMAGE_TILING_OPTIMAL,
            false,
            false,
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
            planes: [OnceLock::new(), OnceLock::new(), OnceLock::new()],
            plane_memories: [OnceLock::new(), OnceLock::new(), OnceLock::new()],
            ycbcr_gen: AtomicU64::new(0),
            host_linear: AtomicBool::new(false),
            sparse_bindings: Mutex::new(SparseBindings::default()),
        };
        let _ = obj.texture.set(tex);
        Ok(obj)
    }

    pub fn is_ycbcr(&self) -> bool {
        vk_ycbcr_format_info(self.format).is_some()
    }

    pub fn mark_ycbcr_dirty(&self) {
        if self.is_ycbcr() {
            self.ycbcr_gen.fetch_add(1, Ordering::Release);
        }
    }

    pub fn plane_mtl(&self, plane: usize) -> Option<&Retained<ProtocolObject<dyn MTLTexture>>> {
        if plane < 3 {
            self.planes[plane].get()
        } else {
            None
        }
    }

    pub fn plane_memory_requirements(&self, plane: Option<usize>) -> VkMemoryRequirements {
        if let Some(yi) = vk_ycbcr_format_info(self.format) {
            let one = |p: usize| {
                let pl = yi.planes[p];
                let desc = make_plane_descriptor(
                    self.dev,
                    pl,
                    self.extent,
                    self.mip_levels,
                    self.array_layers,
                    true,
                );
                let sa = self.dev.dev.heapTextureSizeAndAlignWithDescriptor(&desc);
                let row_align = self
                    .dev
                    .dev
                    .minimumLinearTextureAlignmentForPixelFormat(pl.mtl_format)
                    .max(16) as u64;
                let w = self.extent.width.div_ceil(pl.div_x).max(1) as u64;
                let h = self.extent.height.div_ceil(pl.div_y).max(1) as u64;
                let lin_sz = (w * pl.bpb as u64).next_multiple_of(row_align) * h;
                let align = (sa.align as u64).max(row_align).max(256);
                let size = (sa.size as u64).max(lin_sz).max(256);
                (size, align)
            };
            if let Some(p) = plane.filter(|&p| p < yi.plane_count) {
                let (size, alignment) = one(p);
                return VkMemoryRequirements {
                    size,
                    alignment,
                    memory_type_bits: MEM_TYPE_ALL_BITS,
                };
            }
            let mut total = 0u64;
            let mut max_align = 256u64;
            for p in 0..yi.plane_count {
                let (s, a) = one(p);
                max_align = max_align.max(a);
                total = total.next_multiple_of(a) + s;
            }
            return VkMemoryRequirements {
                size: total.max(256),
                alignment: max_align,
                memory_type_bits: MEM_TYPE_ALL_BITS,
            };
        }
        self.memory_requirements()
    }

    pub fn plane_layout(&self, plane: usize) -> Option<VkSubresourceLayout> {
        let yi = vk_ycbcr_format_info(self.format)?;
        if plane >= yi.plane_count {
            return None;
        }
        let mut offset = 0u64;
        if self.flags & VK_IMAGE_CREATE_DISJOINT_BIT == 0 {
            for p in 0..plane {
                let r = self.plane_memory_requirements(Some(p));
                offset = offset.next_multiple_of(r.alignment) + r.size;
            }
            let cur = self.plane_memory_requirements(Some(plane));
            offset = offset.next_multiple_of(cur.alignment);
        }
        let pl = yi.planes[plane];
        let align = self
            .dev
            .dev
            .minimumLinearTextureAlignmentForPixelFormat(pl.mtl_format)
            .max(16) as u64;
        let w = self.extent.width.div_ceil(pl.div_x).max(1) as u64;
        let h = self.extent.height.div_ceil(pl.div_y).max(1) as u64;
        let row_pitch = (w * pl.bpb as u64).next_multiple_of(align);
        let slice = row_pitch * h;
        Some(VkSubresourceLayout {
            offset,
            size: slice,
            row_pitch,
            array_pitch: slice,
            depth_pitch: slice,
        })
    }

    fn bind_single_ycbcr_plane(
        &self,
        plane: usize,
        pl: YcbcrPlane,
        memory: Arc<VkDeviceMemoryObj>,
        offset: u64,
    ) -> Result<(), VkResult> {
        let desc = make_plane_descriptor(
            self.dev,
            pl,
            self.extent,
            self.mip_levels,
            self.array_layers,
            memory.host_visible,
        );
        let tex = if self.tiling == VK_IMAGE_TILING_LINEAR
            && memory.host_visible
            && self.mip_levels == 1
            && self.array_layers == 1
        {
            let align = self
                .dev
                .dev
                .minimumLinearTextureAlignmentForPixelFormat(pl.mtl_format)
                .max(16);
            let w = self.extent.width.div_ceil(pl.div_x).max(1) as usize;
            let h = self.extent.height.div_ceil(pl.div_y).max(1) as u64;
            let bpr = (w * pl.bpb as usize).next_multiple_of(align);
            let needed = bpr as u64 * h;
            if offset.checked_add(needed).is_some_and(|e| e <= memory.size) {
                let buf = memory.ensure_buffer()?;
                self.host_linear.store(true, Ordering::Release);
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
        };
        if self.planes[plane].set(tex.clone()).is_err() {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        self.dev.add_resident(ProtocolObject::from_ref(&*tex));
        if plane == 0 {
            let _ = self.texture.set(tex);
        }
        let _ = self.plane_memories[plane].set(memory);
        Ok(())
    }

    pub fn bind_plane(
        &self,
        plane: Option<usize>,
        memory: Arc<VkDeviceMemoryObj>,
        offset: u64,
    ) -> Result<(), VkResult> {
        if let Some(yi) = vk_ycbcr_format_info(self.format) {
            if let Some(p) = plane {
                if p >= yi.plane_count {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                }
                self.bind_single_ycbcr_plane(p, yi.planes[p], memory, offset)?;
            } else {
                let mut cur = 0u64;
                for p in 0..yi.plane_count {
                    let r = self.plane_memory_requirements(Some(p));
                    cur = cur.next_multiple_of(r.alignment);
                    let off = offset.checked_add(cur).ok_or(VK_ERROR_INITIALIZATION_FAILED)?;
                    self.bind_single_ycbcr_plane(p, yi.planes[p], Arc::clone(&memory), off)?;
                    cur += r.size;
                }
            }
            self.mark_ycbcr_dirty();
            return Ok(());
        }
        self.bind(memory, offset)
    }

    pub fn memory_requirements(&self) -> VkMemoryRequirements {
        if self.is_ycbcr() {
            return self.plane_memory_requirements(None);
        }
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
            self.tiling,
            false,
            false,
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
        let transient_bit = if self.tiling == VK_IMAGE_TILING_OPTIMAL
            && self.usage & VK_IMAGE_USAGE_TRANSIENT_ATTACHMENT_BIT != 0
            && self.usage
                & (VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT
                    | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT)
                != 0
        {
            1 << MEM_TYPE_LAZILY_ALLOCATED
        } else {
            0
        };
        VkMemoryRequirements {
            size: (sa.size as u64).max(256),
            alignment: (sa.align as u64).max(256),
            memory_type_bits: MEM_TYPE_ALL_BITS | transient_bit,
        }
    }

    pub fn bind(&self, memory: Arc<VkDeviceMemoryObj>, offset: u64) -> Result<(), VkResult> {
        if self.is_ycbcr() {
            return self.bind_plane(None, memory, offset);
        }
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
            self.tiling,
            memory.host_visible,
            memory.lazily_allocated,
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
            if stored.storageMode() != MTLStorageMode::Memoryless {
                self.dev.add_resident(ProtocolObject::from_ref(&**stored));
            }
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
            if self.is_ycbcr() {
                for p in &self.planes {
                    if let Some(tex) = p.get() {
                        self.dev.remove_resident(ProtocolObject::from_ref(&**tex));
                    }
                }
            } else if let Some(tex) = self.texture.get() {
                if tex.storageMode() != MTLStorageMode::Memoryless {
                    self.dev.remove_resident(ProtocolObject::from_ref(&**tex));
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct VkSamplerYcbcrConversionObj {
    pub info: YcbcrFormatInfo,
    pub ycbcr_model: u32,
    pub ycbcr_range: u32,
    pub components: [u32; 4],
    pub x_chroma_offset: u32,
    pub y_chroma_offset: u32,
    pub chroma_filter: u32,
}

impl VkSamplerYcbcrConversionObj {
    pub fn new(ci: &VkSamplerYcbcrConversionCreateInfo) -> Result<Self, VkResult> {
        let info = vk_ycbcr_format_info(ci.format).ok_or(VK_ERROR_FORMAT_NOT_SUPPORTED)?;
        if ci.ycbcr_model > 4 || ci.ycbcr_range > 1 {
            return Err(VK_ERROR_FEATURE_NOT_PRESENT);
        }
        Ok(Self {
            info,
            ycbcr_model: ci.ycbcr_model,
            ycbcr_range: ci.ycbcr_range,
            components: [
                ci.components.r,
                ci.components.g,
                ci.components.b,
                ci.components.a,
            ],
            x_chroma_offset: ci.x_chroma_offset,
            y_chroma_offset: ci.y_chroma_offset,
            chroma_filter: ci.chroma_filter,
        })
    }
}

pub struct VkImageViewObj {
    pub image: Arc<VkImageObj>,
    pub texture: Retained<ProtocolObject<dyn MTLTexture>>,
    pub ycbcr: Option<Arc<VkSamplerYcbcrConversionObj>>,
    ycbcr_last_gen: AtomicU64,
    owns_texture: bool,
    pub base_mip: u32,
    pub level_count: u32,
    pub base_layer: u32,
    pub layer_count: u32,
}

unsafe impl Send for VkImageViewObj {}
unsafe impl Sync for VkImageViewObj {}

impl Drop for VkImageViewObj {
    fn drop(&mut self) {
        if self.owns_texture {
            self.image
                .dev
                .remove_resident(ProtocolObject::from_ref(&*self.texture));
        }
    }
}

impl VkImageViewObj {
    pub fn needs_ycbcr_resolve(&self) -> bool {
        self.ycbcr.is_some()
            && (self.image.host_linear.load(Ordering::Acquire)
                || self.ycbcr_last_gen.load(Ordering::Acquire)
                    != self.image.ycbcr_gen.load(Ordering::Acquire))
    }

    pub fn mark_ycbcr_resolved(&self) {
        let g = self.image.ycbcr_gen.load(Ordering::Acquire);
        self.ycbcr_last_gen.store(g, Ordering::Release);
    }

    pub fn new(
        image: Arc<VkImageObj>,
        ci: &VkImageViewCreateInfo,
        ycbcr: Option<Arc<VkSamplerYcbcrConversionObj>>,
        min_lod: f32,
    ) -> Result<Self, VkResult> {
        let r = ci.subresource_range;
        let base_mip = r.base_mip_level;
        let level_count = if r.level_count == VK_REMAINING_MIP_LEVELS {
            image.mip_levels.saturating_sub(base_mip)
        } else {
            r.level_count
        }
        .max(1);
        let base_layer = r.base_array_layer;
        let layer_count = if r.layer_count == VK_REMAINING_ARRAY_LAYERS {
            image.array_layers.saturating_sub(base_layer)
        } else {
            r.layer_count
        }
        .max(1);
        if let Some(plane_idx) = ycbcr_plane_index(r.aspect_mask) {
            if let Some(pt) = image.plane_mtl(plane_idx) {
                let pf = vk_format_to_mtl(ci.format).unwrap_or_else(|| pt.pixelFormat());
                let tex = if base_mip == 0
                    && level_count == image.mip_levels
                    && base_layer == 0
                    && layer_count == image.array_layers
                    && pf == pt.pixelFormat()
                    && vk_swizzle_is_identity(ci.components)
                {
                    pt.clone()
                } else {
                    let vt = if ci.view_type == 5 || layer_count > 1 {
                        MTLTextureType::Type2DArray
                    } else {
                        MTLTextureType::Type2D
                    };
                    unsafe {
                        pt.newTextureViewWithPixelFormat_textureType_levels_slices(
                            pf,
                            vt,
                            NSRange {
                                location: base_mip as usize,
                                length: level_count as usize,
                            },
                            NSRange {
                                location: base_layer as usize,
                                length: layer_count as usize,
                            },
                        )
                    }
                    .ok_or(VK_ERROR_FORMAT_NOT_SUPPORTED)?
                };
                return Ok(Self {
                    image,
                    texture: tex,
                    ycbcr: None,
                    ycbcr_last_gen: AtomicU64::new(0),
                    owns_texture: false,
                    base_mip,
                    level_count,
                    base_layer,
                    layer_count,
                });
            }
        }
        if image.is_ycbcr() || ycbcr.is_some() {
            let conv = ycbcr.ok_or(VK_ERROR_FORMAT_NOT_SUPPORTED)?;
            for p in 0..conv.info.plane_count {
                if image.plane_mtl(p).is_none() {
                    return Err(VK_ERROR_INITIALIZATION_FAILED);
                }
            }
            let desc = MTLTextureDescriptor::new();
            desc.setPixelFormat(if conv.info.bit_depth <= 8 {
                MTLPixelFormat::RGBA8Unorm
            } else {
                MTLPixelFormat::RGBA16Float
            });
            let w = (image.extent.width >> base_mip).max(1) as usize;
            let h = (image.extent.height >> base_mip).max(1) as usize;
            unsafe {
                desc.setWidth(w);
                desc.setHeight(h);
                desc.setDepth(1);
                desc.setMipmapLevelCount(level_count as usize);
                desc.setSampleCount(1);
                if ci.view_type == 5 || layer_count > 1 {
                    desc.setTextureType(MTLTextureType::Type2DArray);
                    desc.setArrayLength(layer_count as usize);
                } else {
                    desc.setTextureType(MTLTextureType::Type2D);
                    desc.setArrayLength(1);
                }
            }
            desc.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
            desc.setStorageMode(MTLStorageMode::Private);
            desc.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
            let tex = image
                .dev
                .dev
                .newTextureWithDescriptor(&desc)
                .ok_or(VK_ERROR_OUT_OF_DEVICE_MEMORY)?;
            image.dev.add_resident(ProtocolObject::from_ref(&*tex));
            return Ok(Self {
                image,
                texture: tex,
                ycbcr: Some(conv),
                ycbcr_last_gen: AtomicU64::new(0),
                owns_texture: true,
                base_mip,
                level_count,
                base_layer,
                layer_count,
            });
        }
        let base_tex = image.mtl().ok_or(VK_ERROR_INITIALIZATION_FAILED)?;
        let mtl_format = vk_format_to_mtl(ci.format).ok_or(VK_ERROR_FORMAT_NOT_SUPPORTED)?;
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

        // Vulkan and Metal both express `minLod` relative to the image, not to the view.
        let min_lod = m41::resolve_view_min_lod((base_mip, level_count), min_lod);
        if min_lod > 0.0 && !supports_image_view_min_lod(image.dev) {
            return Err(VK_ERROR_FORMAT_NOT_SUPPORTED);
        }
        let same_whole = min_lod == 0.0
            && mtl_format == image.mtl_format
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
                if min_lod > 0.0 {
                    m41::texture_view_with_min_lod(
                        base_tex, mtl_format, view_type, levels, slices, Some(swizzle), min_lod,
                    )
                } else if vk_swizzle_is_identity(ci.components) {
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
            image,
            texture,
            ycbcr: None,
            ycbcr_last_gen: AtomicU64::new(0),
            owns_texture: false,
            base_mip,
            level_count,
            base_layer,
            layer_count,
        })
    }
}

pub struct VkSamplerObj {
    pub mtl: Retained<ProtocolObject<dyn MTLSamplerState>>,
    pub array: ArraySampler,
    pub _ycbcr: Option<Arc<VkSamplerYcbcrConversionObj>>,
}

unsafe impl Send for VkSamplerObj {}
unsafe impl Sync for VkSamplerObj {}

impl VkSamplerObj {
    pub fn new(
        dev: &Device,
        ci: &VkSamplerCreateInfo,
        ycbcr: Option<Arc<VkSamplerYcbcrConversionObj>>,
    ) -> Result<Self, VkResult> {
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
        Ok(Self {
            mtl,
            array,
            _ycbcr: ycbcr,
        })
    }
}
